use super::*;
mod draft;

const SETTINGS: &str = "/api/v1/wisps/settings";
pub(super) const ERRANDS: &str = "Standing errands";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
struct Saved {
    enabled: bool,
    auto_release: bool,
    revision: i64,
}

#[derive(Default, PartialEq, Eq)]
enum Status {
    #[default]
    Idle,
    Loading,
    Saving,
    Failed(&'static str),
}

#[derive(Default)]
pub(super) struct State {
    epoch: Option<u64>,
    saved: Option<Saved>,
    status: Status,
    switch_focus: Option<FocusHandle>,
}

impl Workspace {
    pub(in crate::shell::hub::tools) fn load_wisp_settings(&mut self, w: &mut Window, cx: &mut Cx) {
        let state = &mut self.hub.tools.prefs.wisps;
        if state.epoch != Some(self.account.epoch) {
            *state = State {
                epoch: Some(self.account.epoch),
                switch_focus: Some(cx.focus_handle()),
                ..Default::default()
            };
            self.hub.data.remove(ERRANDS);
        }
        if matches!(state.status, Status::Loading | Status::Saving) {
            return;
        }
        state.status = Status::Loading;
        self.request(
            Method::GET,
            SETTINGS.into(),
            None,
            w,
            cx,
            |s, result, _, _| {
                let state = &mut s.hub.tools.prefs.wisps;
                state.saved = result.ok().and_then(|v| serde_json::from_value(v).ok());
                state.status = if state.saved.is_some() {
                    Status::Idle
                } else {
                    Status::Failed("Couldn’t load Wisps settings.")
                };
                let enabled = state.saved.is_some_and(|v| v.enabled);
                s.sync_wisp_permission(enabled);
            },
        );
        cx.notify();
    }

    fn confirm_wisp_toggle(&mut self, w: &mut Window, cx: &mut Cx) {
        let state = &self.hub.tools.prefs.wisps;
        let Some(saved) = state.saved.filter(|_| {
            self.client.is_some()
                && state.status == Status::Idle
                && state.epoch == Some(self.account.epoch)
        }) else {
            return;
        };
        let epoch = self.account.epoch;
        let (title, action, details) = if saved.enabled {
            let count = match self.standing_errands().map(<[Value]>::len) {
                Some(0) => "You have no standing errands in the current list.".into(),
                Some(1) => "You have 1 standing errand in the current list.".into(),
                Some(n @ 100..) => format!("You have at least {n} standing errands."),
                Some(n) => format!("You have {n} standing errands in the current list."),
                None => "The standing errand count is unavailable.".into(),
            };
            (
                "Turn off Wisps?",
                "Turn off Wisps",
                format!(
                    "{count} Turning off Wisps parks errands, drops queued checks and requests cancellation of running work. Work already running may still cost money while it stops. Drafts, history and unresolved decisions stay saved. Resume each errand individually after turning Wisps back on."
                ),
            )
        } else {
            (
                "Turn on Wisps?",
                "Turn on Wisps",
                "This lets you draft and release background errands for your account in this workspace. Released errands can use a model and spend against their budget. Existing errands stay asleep until you resume them.".into(),
            )
        };
        self.show_sheet(
            Sheet::new(title, details)
                .on_cancel("Cancel", Self::focus_wisps_switch)
                .action(action, move |s, _, w, cx| {
                    let state = &s.hub.tools.prefs.wisps;
                    if s.client.is_none()
                        || s.account.epoch != epoch
                        || state.status != Status::Idle
                        || state.saved != Some(saved)
                    {
                        return Err(
                            "Wisps settings changed. Cancel and review the current setting.".into(),
                        );
                    }
                    s.close_sheet(cx);
                    s.focus_wisps_switch(w, cx);
                    s.save_wisp_settings(saved, false, w, cx);
                    Ok(())
                }),
            w,
            cx,
        );
    }

    fn confirm_auto(&mut self, w: &mut Window, cx: &mut Cx) {
        let state = &self.hub.tools.prefs.wisps;
        let Some(saved) = state.saved.filter(|v| {
            v.enabled && state.status == Status::Idle && state.epoch == Some(self.account.epoch)
        }) else {
            return;
        };
        let epoch = self.account.epoch;
        let (title, action, detail) = if saved.auto_release {
            (
                "Review every Wisp?",
                "Turn off auto-release",
                "Pending automatic releases will be cancelled. Released Wisps will keep running.",
            )
        } else {
            (
                "Allow automatic release?",
                "Allow auto-release",
                "Only read-only desktop drafts with no open questions or missing setup qualify. The limit is one check per hour and $2 per week or $1 once. You have 10 seconds to undo before checks can start.",
            )
        };
        self.show_sheet(
            Sheet::new(title, detail).action(action, move |s, _, w, cx| {
                let state = &s.hub.tools.prefs.wisps;
                if epoch != s.account.epoch
                    || state.saved != Some(saved)
                    || state.status != Status::Idle
                {
                    return Err("Settings changed. Reopen Wisps.".into());
                }
                s.close_sheet(cx);
                s.save_wisp_settings(saved, true, w, cx);
                Ok(())
            }),
            w,
            cx,
        );
    }

    fn focus_wisps_switch(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(focus) = &self.hub.tools.prefs.wisps.switch_focus {
            w.focus(focus, cx);
        }
    }

    fn save_wisp_settings(&mut self, saved: Saved, auto: bool, w: &mut Window, cx: &mut Cx) {
        let mut body = json!({"enabled":!saved.enabled, "revision":saved.revision});
        if auto {
            body = json!({"enabled":true,"revision":saved.revision,"auto_release":!saved.auto_release});
        }
        self.hub.tools.prefs.wisps.status = Status::Saving;
        self.request(
            Method::PUT,
            SETTINGS.into(),
            Some(body),
            w,
            cx,
            move |s, result, w, cx| {
                let state = &mut s.hub.tools.prefs.wisps;
                let result = result.and_then(|v| {
                    serde_json::from_value::<Saved>(v).map_err(|_| "Unexpected response")
                });
                match result {
                    Ok(saved) => {
                        state.saved = Some(saved);
                        state.status = Status::Idle;
                        s.sync_wisp_permission(saved.enabled);
                        s.refresh_visible_wisps(w, cx);
                        if s.route() == Some(Route::Settings) && s.hub.tools.prefs.page == "wisps" {
                            s.fetch_hub(ERRANDS, "wisps".into(), w, cx);
                        }
                    }
                    Err(reason) => {
                        // A conflict or an ambiguous response needs a read before a new decision.
                        state.status = Status::Failed(reason);
                    }
                }
            },
        );
    }

    fn standing_errands(&self) -> Option<&[Value]> {
        if self.client.is_none()
            || self.hub.tools.prefs.wisps.epoch != Some(self.account.epoch)
            || self.hub.pending.contains_key(ERRANDS)
        {
            return None;
        }
        self.hub.data(ERRANDS)["wisps"]
            .as_array()
            .map(Vec::as_slice)
    }

    fn wisp_errands(&self, can_resume: bool, cx: &Cx) -> Div {
        let mut group = pref_group();
        let Some(errands) = self.standing_errands() else {
            return group.child(pref_row().child(meta(
                if self.hub.pending.contains_key(ERRANDS) {
                    "Loading standing errands…"
                } else {
                    "Standing errands are unavailable."
                },
            )));
        };
        if errands.is_empty() {
            return group.child(pref_row().child(meta("No standing errands.")));
        }
        for (i, item) in errands.iter().enumerate() {
            let (id, chat) = (string(item, "id"), string(item, "chat_id"));
            let title = string(item, "title");
            let status = match field(item, "status") {
                "waiting_wake" => "Watching",
                "paused_user" => "Paused",
                "paused_needs_you" | "awaiting_approval" => "Needs you",
                "running_worker" => "Running",
                "verifying" => "Verifying",
                "stopping" => "Stopping",
                "countdown_next" => "Waiting for next check",
                _ => "Review in Chat",
            };
            let mut line = pref_row()
                .child(crate::shell::character::wisp(
                    i,
                    item["character_svg"].as_str(),
                    field(item, "status"),
                    36.,
                ))
                .child(setting(&title, status))
                .child(
                    link(("inspect-wisp", i), "Inspect", cx, move |s, w, cx| {
                        s.hub_open(&format!("/chat/{chat}"), w, cx)
                    })
                    .accessibility_label(format!("Inspect {title}"))
                    .disabled(!valid(field(item, "chat_id"))),
                );
            if valid(&id) {
                if can_resume && field(item, "status") == "paused_user" {
                    let id = id.clone();
                    line = line.child(
                        link(("resume-wisp", i), "Resume", cx, move |s, w, cx| {
                            s.hub_write(
                                Method::POST,
                                format!("goals/{id}/wake"),
                                Some(json!({"run_now":false})),
                                w,
                                cx,
                            );
                        })
                        .accessibility_label(format!("Resume {title}"))
                        .disabled(self.hub.busy),
                    );
                }
                line = line.child(
                    link(("stop-wisp", i), "Stop…", cx, {
                        let title = title.clone();
                        move |s, w, cx| {
                            s.ask(
                                format!("Stop {title}? Future checks will stop and its history will stay saved."),
                                Method::POST,
                                format!("goals/{id}/stop"),
                                None,
                                cx,
                            );
                            w.focus(&s.focus, cx);
                        }
                    })
                    .accessibility_label(format!("Stop {title}"))
                    .disabled(self.hub.busy),
                );
            }
            group = group.when(i > 0, |g| g.child(rule())).child(line);
        }
        group
    }

    pub(super) fn wisps_pane(&self, cx: &Cx) -> Div {
        let state = &self.hub.tools.prefs.wisps;
        let current = self.client.is_some() && state.epoch == Some(self.account.epoch);
        let saved = state.saved.filter(|_| current);
        let enabled = saved.is_some_and(|saved| saved.enabled);
        let can_toggle = saved.is_some() && state.status == Status::Idle;
        let status = match (current, &state.status, saved) {
            (true, Status::Saving, _) => "Saving…",
            (true, Status::Loading, _) => "Checking…",
            (_, _, Some(saved)) if saved.enabled => "On",
            (_, _, Some(_)) => "Off",
            _ => "Unavailable",
        };
        let toggle = pref_switch("wisps-enabled", "Enable Wisps", enabled)
            .debug_selector(|| "wisps-switch".into())
            .when_some(state.switch_focus.as_ref(), |b, focus| b.track_focus(focus))
            .accessibility_label(format!("Enable Wisps · {status}"))
            .disabled(!can_toggle)
            .on_click(cx.listener(|s, _, w, cx| s.confirm_wisp_toggle(w, cx)));
        let mut master = pref_group().child(
            pref_row()
                .child(setting("Enable Wisps", if enabled {
                    "Released errands run in the background and can spend against their budgets."
                } else if saved.is_some() {
                    "Wisps can’t draft, start or wake. Ordinary Chat goals and automations still work. Turning Wisps on leaves existing errands asleep."
                } else {
                    "Wisps start off by default. Connect to Vesper to check the saved setting."
                }))
                .child(row().gap_2().child(label(status)).child(toggle)),
        );
        if enabled {
            master = master.child(rule()).child(
                pref_row()
                    .child(setting(
                        "Draft an errand",
                        "Choose a persona, duration and companion.",
                    ))
                    .child(
                        link("new-wisp", "New Wisp…", cx, Self::new_wisp)
                            .disabled(!can_toggle)
                            .debug_selector(|| "new-wisp".into()),
                    ),
            );
        }
        if current && let Status::Failed(reason) = state.status {
            master = master.child(rule()).child(
                pref_row()
                    .child(setting(
                        if saved.is_some() {
                            "Couldn’t save Wisps settings"
                        } else {
                            reason
                        },
                        if saved.is_some() {
                            reason
                        } else {
                            "Retry to check the current setting."
                        },
                    ))
                    .child(link("retry-wisps", "Retry", cx, Self::load_wisp_settings)),
            );
        }
        let auto_release = saved.is_some_and(|v| v.auto_release);
        let release_status = if auto_release { "On" } else { "Off" };
        pref_body()
            .child(master)
            .child(
                stack().gap_2().child(pref_header("Standing errands")).child(self.wisp_errands(enabled && can_toggle, cx)),
            )
            .child(stack().gap_2().child(pref_header("Release")).child(
                pref_group().child(
                    pref_row()
                        .child(setting("Auto-release low-risk Wisps", "Read-only desktop drafts can start after 10 seconds. Undo keeps the draft for review."))
                        .child(row().gap_2().child(label(release_status)).child(
                            pref_switch("wisps-auto-release", "Auto-release low-risk Wisps", auto_release)
                                .debug_selector(|| "wisps-auto-release".into())
                                .disabled(!enabled || !can_toggle).on_click(cx.listener(|s,_,w,cx|s.confirm_auto(w,cx))),
                        )),
                ),
            ))
            .child(stack().gap_2().child(pref_header("Defaults for new Wisps")).child(
                pref_group()
                    .child(pref_row().child(setting("Spending limit", "$1 once or $2 per week. Weekly budgets reset Monday at 00:00 UTC. A final check can exceed the limit.")))
            ))
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests;

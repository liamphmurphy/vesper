use super::*;
use Dialog::*;
use gpui_component::checkbox::Checkbox;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};

fn detail(key: &'static str, value: impl Into<SharedString>) -> Div {
    row()
        .flex_wrap()
        .justify_between()
        .child(meta(key))
        .child(div().min_w_0().whitespace_normal().child(value.into()))
}
fn warning(text: impl Into<SharedString>) -> Div {
    stack()
        .w_full()
        .rounded(px(8.))
        .p_3()
        .bg(rgb(hig::CAUTION))
        .child(meta(text).text_color(rgb(GOLD)).whitespace_normal())
}

fn cancel(name: &'static str, cx: &Cx) -> Button {
    link("close-cluster-dialog", name, cx, |s, _, _| {
        s.close_cluster_dialog();
    })
}

fn primary(button: Button) -> Button {
    button.primary().min_h(rems(2.25)).px_3().rounded(px(7.))
}

impl Workspace {
    pub(in crate::shell::hub) fn close_cluster_dialog(&mut self) -> bool {
        if self.hub.tools.pages.clusters.dialog.take().is_some() {
            self.releases_mut().review = Review::default();
            true
        } else {
            false
        }
    }

    pub(in crate::shell::hub::tools::pages::clusters) fn open_cluster_dialog(
        &mut self,
        d: Dialog,
        cx: &mut Cx,
    ) {
        self.close_cluster_dialog();
        self.hub.tools.pages.clusters.dialog = Some(d);
        cx.notify();
    }

    pub(in crate::shell::hub) fn cluster_dialog(&self, cx: &Cx) -> Option<Div> {
        if self.route() != Some(Route::Page(Clusters)) {
            return None;
        }
        let d = self.hub.tools.pages.clusters.dialog.clone()?;
        let review = &self.releases().review;
        let (title, r, step) = match &d {
            Connection => ("Cluster connection", None, None),
            Version(r) => (
                match (r, self.can_change(*r)) {
                    (Runner, true) => "Deploy runner",
                    (Control, true) => "Upgrade control plane",
                    (Runner, false) => "Preview runner",
                    (Control, false) => "Preview control plane",
                },
                Some(*r),
                Some(0),
            ),
            Changes(r) => ("Preview changes", Some(*r), Some(1)),
            Approval(r) => (
                if *r == Control {
                    "Review control plane upgrade"
                } else {
                    "Review runner deployment"
                },
                Some(*r),
                Some(2),
            ),
            Progress(r, _) => ("Deployment details", Some(*r), Some(3)),
        };
        let mut header = row()
            .flex_none()
            .px_5()
            .py_4()
            .border_b_1()
            .border_color(rgb(BORDER));
        if let Some(r) = r {
            header = header.child(r.mark());
        }
        header = header
            .child(section_title(title).flex_1().whitespace_normal())
            .child(
                tool("Close deployment dialog", hig::icon(Glyph::X, MUTED, 16.))
                    .track_focus(&self.cancel_focus)
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.close_cluster_dialog();
                        cx.notify()
                    })),
            );
        let mut content = stack().w_full().gap_3().p_5();
        let mut actions = row()
            .flex_wrap()
            .flex_none()
            .justify_end()
            .bg(rgb(hig::CHROME))
            .border_t_1()
            .border_color(rgb(BORDER))
            .px_5()
            .py_3();
        if let Some(step) = step
            && let Some(r) = r
        {
            let mut steps = row().flex_wrap().justify_between();
            for (i, name) in ["Version", "Changes", "Approval", "Rollout"]
                .into_iter()
                .enumerate()
            {
                steps = steps.child(meta(format!("{}. {name}", i + 1)).when(step == i, |d| {
                    d.text_color(rgb(BLUE)).font_weight(FontWeight::SEMIBOLD)
                }));
            }
            if matches!(&d, Progress(_, id) if self.releases().channel(r).tracking.as_ref() == Some(id))
                || (!matches!(d, Progress(..)) && self.can_change(r))
            {
                content = content.child(steps).child(rule());
            }
        }
        if let Some(r) = r
            && let Some(target) = self.cluster_target()
        {
            let host = field(self.hub.data("Clusters"), "runner_node_name");
            content = content
                .child(detail("Context", target.context))
                .child(detail(
                    "Namespace / release",
                    format!("vesper / {}", r.name()),
                ))
                .child(detail(
                    "Host",
                    if host.is_empty() {
                        target.node
                    } else {
                        format!("{host} · {}", target.node)
                    },
                ));
        }
        let stale = r.is_some() && self.reviewed_target().is_none();
        if stale {
            content = content.child(warning(
                "The target changed or is unavailable. Close this review and refresh the cluster.",
            ));
            actions = actions.child(cancel("Close", cx));
        } else {
            match d {
                Connection => {
                    content = content.child(self.connection_picker(cx));
                    actions = actions.child(cancel("Done", cx));
                }
                Version(r) => (content, actions) = self.version_step(r, content, actions, cx),
                Changes(r) => (content, actions) = self.changes_step(r, content, actions, cx),
                Approval(r) => (content, actions) = self.approval_step(r, content, actions, cx),
                Progress(r, id) => {
                    let ch = self.releases().channel(r);
                    content = content.child(rule()).child(progress(r, ch, &id));
                    actions = actions
                        .child(link("view-history", "View history", cx, |s, w, cx| {
                            s.releases_mut().filter = None;
                            s.cluster_section(HISTORY, w, cx)
                        }))
                        .child(
                            link("check-history", "Check history", cx, move |s, w, cx| {
                                s.release_request(r, Action::History, w, cx)
                            })
                            .disabled(ch.pending),
                        )
                        .child(primary(cancel("Done", cx)));
                }
            }
        }
        if let Some(error) = &review.error {
            content = content.child(warning(error.clone()));
        }
        Some(
            stack()
                .size_full()
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgb(hig::SUNKEN).opacity(0.65))
                .items_center()
                .justify_center()
                .p_4()
                .text_size(rems(0.875))
                .text_color(rgb(TEXT))
                .child(
                    panel()
                        .w_full()
                        .max_w(rems(35.))
                        .max_h_full()
                        .overflow_hidden()
                        .shadow_xl()
                        .tab_group()
                        .child(header)
                        .child(
                            stack()
                                .id(SharedString::from(format!(
                                    "cluster-dialog-{}",
                                    step.unwrap_or(4)
                                )))
                                .overflow_y_scroll()
                                .min_h_0()
                                .w_full()
                                .child(content.flex_none()),
                        )
                        .child(actions),
                ),
        )
    }
    fn version_step(&self, r: Release, mut content: Div, mut actions: Div, cx: &Cx) -> (Div, Div) {
        let state = self.releases();
        let ch = state.channel(r);
        if let Some(installed) = r.installed(self.hub.data(KEY)) {
            content = content.child(detail(
                "Installed",
                format!(
                    "{} · Revision {}",
                    field(installed, "version"),
                    n(installed, "revision")
                ),
            ));
        }
        content = content.child(self.version_picker(r, cx));
        if !self.can_change(r) {
            let reason = ch.error.clone().unwrap_or_else(|| {
                            "Preview only. Deployment requires a signed-in session and an enabled host for this context.".into()
                        });
            content = content.child(meta(reason).whitespace_normal());
        } else if r == Runner
            && let Some(tag) = &state.image
        {
            content = content
                .child(label("Runner image tag (optional)").mt_2())
                .child(Input::new(tag).aria_label("Runner image tag"))
                .child(
                    meta("Use a published image tag to deploy a different runner build.")
                        .whitespace_normal(),
                );
        }
        if r == Control {
            let reason =
                "Upgrading stops the API and disconnects runners while the replacement pod starts.";
            content = content.child(warning(reason));
        }
        content = content
            .child(meta("Previewing changes leaves the cluster untouched.").whitespace_normal());
        actions = actions.child(cancel("Cancel", cx)).child(primary(link(
            "preview-release",
            "Preview changes",
            cx,
            move |s, w, cx| s.preview_release(r, None, w, cx),
        )));
        (content, actions)
    }

    fn changes_step(&self, r: Release, mut content: Div, mut actions: Div, cx: &Cx) -> (Div, Div) {
        let review = &self.releases().review;
        let data = &review.preview;
        let preview = &data["review"]["preview"];
        actions = actions
            .child(link("back-version", "Back", cx, move |s, _, cx| {
                s.open_cluster_dialog(Version(r), cx)
            }))
            .child(div().flex_1());
        if review.pending.is_some() {
            content = content.child(
                meta(if preview.is_object() {
                    "Preparing a one-time review…"
                } else {
                    "Comparing the installed release with the rendered chart…"
                })
                .whitespace_normal(),
            );
        } else if preview.is_object() {
            let current = r
                .installed(data)
                .map_or("Not installed", |v| field(v, "version"));
            let version = field(preview, "version");
            content = content
                .child(rule())
                .child(detail("Chart version", format!("{current}  →  {version}")));
            if r == Runner {
                if !review.tag.is_empty() {
                    let text = "The chart preview uses default values. The final plan includes your image tag.";
                    content = content
                        .child(detail("Image tag", review.tag.clone()))
                        .child(meta(text).whitespace_normal());
                }
                content = content.child(
                    meta("Includes the runner NetworkPolicy comparison against the cluster.")
                        .whitespace_normal(),
                );
            } else {
                content = content.child(readiness::panel(data, review.show_readiness, cx));
            }
            let note = "Compared with a local render using vesper-infra values. Secrets and Helm hooks are excluded.";
            content = changes(content, preview).child(meta(note).whitespace_normal());
            if let Some(message) = review.blocked_reason(r) {
                content = content.child(warning(message));
                actions = actions.child(primary(cancel("Done", cx)));
            } else if self.can_change(r) && data[r.capability()] == true {
                if self.releases().busy() {
                    content = content.child(warning("A deployment is in progress. Check deploy history before starting another."));
                }
                actions = actions.child(
                    primary(link(
                        "prepare-release",
                        if r == Runner {
                            "Review deployment"
                        } else {
                            "Review upgrade"
                        },
                        cx,
                        move |s, w, cx| s.release_request(r, Action::Prepare, w, cx),
                    ))
                    .disabled(!self.write_allowed(r)),
                );
            } else {
                actions = actions.child(cancel("Done", cx));
                content = content.child(meta("Read-only preview for this host and context."));
            }
        } else {
            actions = actions.child(primary(link(
                "retry-preview",
                "Retry preview",
                cx,
                move |s, w, cx| s.preview_release(r, None, w, cx),
            )));
        }
        (content, actions)
    }

    fn approval_step(&self, r: Release, mut content: Div, mut actions: Div, cx: &Cx) -> (Div, Div) {
        let review = &self.releases().review;
        let plan = &review.plan;
        let id = string(plan, "plan_id");
        let previous = n(plan, "previous_revision");
        let preview = &plan["preview"];
        let expired = n(plan, "expires_at") <= now();
        content = content.child(rule()).child(
            row()
                .justify_between()
                .flex_wrap()
                .child(hig::badge("One-time approval", BLUE, Glyph::ShieldCheck))
                .child(meta(format!(
                    "Expires {}",
                    local_time(n(plan, "expires_at"))
                ))),
        );
        let current = if r == Control {
            field(plan, "previous_version")
        } else {
            Runner
                .installed(&review.preview)
                .map_or("Install", |v| field(v, "version"))
        };
        content = content.child(detail(
            "Chart version",
            if previous == 0 {
                format!("Install {}", field(preview, "version"))
            } else {
                format!(
                    "{current} → {} · From revision {previous}",
                    field(preview, "version")
                )
            },
        ));
        if r == Control {
            content = content
                .child(detail(
                    "Database schema",
                    format!(
                        "{} → {}",
                        n(plan, "current_schema"),
                        n(plan, "target_schema")
                    ),
                ))
                .child(detail("Tested backup", local_time(n(plan, "backup_at"))))
                .child(detail(
                    "Verified image",
                    format!(
                        "{}…",
                        field(plan, "image_sha256")
                            .chars()
                            .take(12)
                            .collect::<String>()
                    ),
                ));
        } else {
            content = content
                .child(detail(
                    "Image tag",
                    if field(plan, "image_tag").is_empty() {
                        "Chart default".into()
                    } else {
                        string(plan, "image_tag")
                    },
                ))
                .child(detail(
                    "Policy SHA-256",
                    format!(
                        "{}…",
                        field(plan, "policy_sha256")
                            .chars()
                            .take(12)
                            .collect::<String>()
                    ),
                ));
        }
        if r == Control {
            let downtime = "Expect downtime. The API and runners disconnect while the new pod migrates the database. Keep the host running. There is no automatic rollback.";
            let ack = Checkbox::new("ack-control-downtime")
                .label("I accept downtime for this upgrade.")
                .checked(review.acknowledged)
                .on_click(cx.listener(|s, checked: &bool, _, cx| {
                    s.releases_mut().review.acknowledged = *checked;
                    cx.notify()
                }));
            content = content
                .child(warning(downtime))
                .child(div().debug_selector(|| "ack-downtime".into()).child(ack));
        } else {
            let policy = "Active turns may be interrupted. The host applies the network policy first, then runs Helm. If Helm fails, the policy can remain in place.";
            content = content.child(warning(policy));
        }
        let changed = review.preview["review"]["preview"] != *preview;
        if changed {
            content = content.child(warning(
                "The prepared changes differ from the preview. Review this final plan.",
            ));
        }
        content = content.child(
            link(
                "toggle-resources",
                format!(
                    "Resource changes ({}) and verified inputs",
                    array(preview, "changes").len()
                ),
                cx,
                |s, _, _| {
                    s.releases_mut().review.expanded ^= true;
                },
            )
            .icon(if review.expanded {
                Glyph::ChevronDown
            } else {
                Glyph::ChevronRight
            }),
        );
        if review.expanded {
            content = changes(content, preview)
        }
        if expired {
            content = content.child(warning(
                "This review expired. Go back and prepare a new review.",
            ));
        }
        actions = actions
            .child(link("back-review", "Back", cx, move |s, _, cx| {
                let review = &mut s.releases_mut().review;
                review.plan = Value::Null;
                review.acknowledged = false;
                s.hub.tools.pages.clusters.dialog = Some(Changes(r));
                cx.notify();
            }))
            .child(div().flex_1())
            .child(cancel("Cancel", cx))
            .child(
                primary(link(
                    "approve-release",
                    if r == Runner {
                        "Deploy vesper-runner once"
                    } else {
                        "Upgrade vesper once"
                    },
                    cx,
                    move |s, w, cx| s.release_request(r, Action::Approve(id.clone()), w, cx),
                ))
                .disabled(
                    expired || !self.write_allowed(r) || r == Control && !review.acknowledged,
                ),
            );
        (content, actions)
    }

    fn version_picker(&self, r: Release, cx: &Cx) -> Div {
        let state = self.releases();
        let mut view = stack().mt_2().gap_2().child(label("Chart version"));
        let Some(input) = &state.versions[r as usize] else {
            return view;
        };
        let selected = input.read(cx).value().trim().to_owned();
        let versions = state.version_options(r, self.hub.data(KEY));
        let custom = state.custom_version[r as usize]
            || !selected.is_empty() && !versions.contains(&selected);
        let latest = state.channel(r).latest.clone();
        let stable = latest.as_ref().map_or("Latest stable".to_owned(), |v| {
            format!("{v} (latest stable)")
        });
        let title = if custom {
            "Custom version".to_owned()
        } else if selected.is_empty() {
            stable.clone()
        } else {
            selected.clone()
        };
        let owner = cx.weak_entity();
        let menu = button("chart-version", title)
            .w_full()
            .min_h(rems(2.25))
            .px_3()
            .justify_between()
            .bg(rgb(hig::RAISED))
            .border_1()
            .border_color(rgb(BORDER))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                let choices = std::iter::once((Some(String::new()), stable.clone()))
                    .chain(versions.iter().map(|v| (Some(v.clone()), v.clone())))
                    .chain(std::iter::once((None, "Custom version".into())));
                for (version, label) in choices {
                    let current = if custom {
                        version.is_none()
                    } else {
                        version.as_ref() == Some(&selected)
                    };
                    let owner = owner.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(current).on_click(
                        move |_, w, cx| {
                            let _ = owner.update(cx, |s, cx| {
                                let state = s.releases_mut();
                                state.custom_version[r as usize] = version.is_none();
                                state.review.error = None;
                                if let Some(input) = &state.versions[r as usize] {
                                    input.update(cx, |v, cx| {
                                        if let Some(choice) = &version {
                                            v.set_value(choice.clone(), w, cx);
                                        } else {
                                            v.focus(w, cx);
                                        }
                                    });
                                }
                                cx.notify();
                            });
                        },
                    ));
                }
                menu.scrollable(true)
            });
        view = view.child(menu);
        if custom {
            view = view
                .child(Input::new(input).aria_label("Exact chart version"))
                .child(meta("Enter a stable chart version such as 0.7.4.").whitespace_normal());
        }
        view
    }
}

fn progress(r: Release, ch: &Channel, id: &str) -> Div {
    let mut view = stack().gap_3();
    if let Some(error) = &ch.error {
        view = view.child(warning(error.clone()))
    }
    let Some(op) = ch.receipt(id) else {
        let message = match (ch.tracking.as_deref() == Some(id), r) {
            (true, Control) => {
                "Waiting for the host receipt. API downtime is expected. Keep the host running. Check Helm history and migration logs on the host if the API stays offline."
            }
            (true, Runner) => "Waiting for the host receipt. Check history before trying again.",
            _ => "No receipt for this plan. Verify the release on the host.",
        };
        return view.child(meta(message).whitespace_normal());
    };
    let stage = field(op, "stage");
    let (description, color) = match (r, stage) {
        (Control, "upgrade_failed") => ("Helm failed · inspect release and migration logs", RED),
        (Control, "succeeded") => ("API healthy · host reconnected", GREEN),
        _ => deployment::stage(stage),
    };
    view = view
        .child(detail("Chart version", string(op, "version")))
        .child(detail(
            "Previous revision",
            n(op, "previous_revision").to_string(),
        ))
        .child(detail("Started", local_time(n(op, "started_at"))))
        .child(detail("Updated", local_time(n(op, "updated_at"))));
    if !field(op, "image_tag").is_empty() {
        view = view.child(detail("Image tag", string(op, "image_tag")))
    }
    let steps = if r == Runner {
        [
            ("checking", "Check approved inputs"),
            ("applying_policy", "Apply network policy"),
            ("upgrading", "Roll out Helm release"),
            ("verifying", "Verify rollout and revision"),
        ]
    } else {
        [
            ("checking", "Check approved inputs"),
            ("upgrading", "Upgrade Helm release"),
            ("verifying", "Verify rollout and revision"),
            ("reconnecting", "Reconnect API and host"),
        ]
    };
    if let Some(at) = steps
        .iter()
        .position(|(s, _)| *s == stage)
        .or((stage == "succeeded").then_some(4))
    {
        view = view.child(hig::meter(at as f32 / 4., color));
        for (i, (_, title)) in steps.iter().enumerate() {
            let (glyph, ink) = if i < at {
                (Glyph::CircleCheck, GREEN)
            } else if i == at {
                (Glyph::Clock, BLUE)
            } else {
                (Glyph::CircleDashed, MUTED)
            };
            view = view.child(
                row()
                    .child(hig::icon(glyph, ink, 15.))
                    .child(meta(*title).text_color(rgb(ink))),
            );
        }
    }
    if r == Control && stage != "succeeded" {
        let recovery = "Keep the host running. If the API stays offline, inspect Helm history and migration logs. Verify schema compatibility before any manual rollback.";
        view = view.child(warning(recovery));
    }
    view.child(meta(description).text_color(rgb(color)).whitespace_normal())
}
fn changes(mut view: Div, preview: &Value) -> Div {
    let changes = array(preview, "changes");
    let short = |key| field(preview, key).chars().take(12).collect::<String>();
    view = view.child(
        meta(format!(
            "{} {} · SHA-256 · chart {}… · values {}…",
            changes.len(),
            if changes.len() == 1 {
                "change"
            } else {
                "changes"
            },
            short("chart_sha256"),
            short("values_sha256")
        ))
        .whitespace_normal(),
    );
    if changes.is_empty() {
        view = view.child(meta("No changes to the compared resources."));
    }
    for change in changes {
        let (action, color) = match field(change, "action") {
            "add" => ("+ Add", GREEN),
            "remove" => ("− Remove", RED),
            _ => ("~ Change", GOLD),
        };
        view = view.child(
            row()
                .flex_wrap()
                .py_1()
                .border_b_1()
                .border_color(rgb(hig::LINE))
                .child(div().w(rems(6.)).child(badge_pill(action, color, 0.14)))
                .child(meta(string(change, "kind")))
                .child(label(string(change, "name")).whitespace_normal()),
        );
    }
    view
}

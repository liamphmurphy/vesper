//! A live reply owns one motion cue. The transcript, composer and tool history
//! keep separate scroll positions regardless of the number of calls.
use super::*;
use gpui::AnimationExt;

impl Document {
    pub(in crate::shell) fn orbit_visible(&self) -> bool {
        !self.deleted
            && !self.stopped()
            && !self.interruptions.stopping()
            && self.session.as_ref().is_some_and(|s| {
                (s.busy || self.pending_send()) && s.error.is_none() && !s.interrupted()
            })
    }
}

impl Activity {
    fn running_step(&self) -> Option<&Step> {
        let (_, seq, run) = self.active()?;
        run.turns
            .get(&seq)?
            .iter()
            .rev()
            .find(|s| s.done.is_none() && !rows::is_folded_bookkeeping(s))
    }

    pub(in crate::shell) fn tool_running(&self) -> bool {
        !self.streaming
            && (self.running_step().is_some()
                || self.active().is_some_and(|(_, seq, r)| {
                    r.lanes.get(&seq).is_some_and(|v| lanes::working(v))
                }))
    }

    pub(in crate::shell) fn turn_tier(&self) -> vesper_client_store::turn_activity::TaTurnTier {
        use vesper_client_store::turn_activity::TaTurnTier;
        let Some((_, seq, run)) = self.active() else {
            return TaTurnTier::PureChat;
        };
        classify_run_turn_tier(run, seq)
    }

    /// Sticky Quiet post-work: returns true once any turn in the thread has escalated to Real Work.
    pub(in crate::shell) fn thread_has_real_work(&self) -> bool {
        use vesper_client_store::turn_activity::TaTurnTier;
        self.runs.values().any(|run| {
            run.turns
                .keys()
                .chain(run.lanes.keys())
                .any(|&seq| classify_run_turn_tier(run, seq) == TaTurnTier::RealWork)
        })
    }

    pub(super) fn disclosure(&self) -> Option<String> {
        use vesper_client_store::turn_activity::TaTurnTier;
        if self.turn_tier() != TaTurnTier::RealWork {
            return None;
        }
        let (_, seq, r) = self.active()?;
        let count = r.turns.get(&seq).map_or(0, Vec::len);
        if count > 0 {
            return Some(log::quantity(count, "step"));
        }
        let agents = r.lanes.get(&seq)?.len();
        (agents > 0).then(|| log::quantity(agents, "subagent"))
    }
}

fn classify_run_turn_tier(run: &Run, seq: u64) -> vesper_client_store::turn_activity::TaTurnTier {
    use vesper_client_store::turn_activity::ta_classify_turn_tier;
    let steps = run.turns.get(&seq).map_or(&[][..], Vec::as_slice);
    let tool_names = steps.iter().map(|s| s.tool.clone()).collect();
    let has_subagents = run.lanes.get(&seq).is_some_and(|v| !v.is_empty());
    let has_failed_tool = steps.iter().any(|s| s.done == Some(false));
    let has_mid_turn_pivot = run.notes.get(&seq).is_some_and(|notes| {
        notes.iter().any(|n| {
            let trimmed = n.text.trim_start();
            trimmed.starts_with("New approach:") || trimmed.starts_with("Surprise:")
        })
    });
    ta_classify_turn_tier(
        tool_names,
        has_subagents,
        has_failed_tool,
        has_mid_turn_pivot,
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Wait,
    Tools,
    Stream,
    Attention,
}

impl Phase {
    fn motion(self, still: bool) -> bool {
        !still && matches!(self, Self::Wait | Self::Tools)
    }
}

fn ring(color: u32, phase: Phase, t: f32) -> Div {
    let opacity = match phase {
        Phase::Stream => 0.38,
        Phase::Tools => 1.,
        _ => 0.78,
    };
    div()
        .absolute()
        .inset_0()
        .rounded_full()
        .border_2()
        .border_color(rgb(color).opacity(if phase == Phase::Stream {
            opacity
        } else {
            0.24
        }))
        .when(matches!(phase, Phase::Wait | Phase::Tools), |v| {
            v.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        let angle = t * std::f32::consts::TAU;
                        let radius = bounds.size.width * 0.5 - px(1.);
                        let at = |theta: f32| {
                            bounds.center() + point(radius * theta.sin(), -radius * theta.cos())
                        };
                        let mut arc = PathBuilder::stroke(px(2.5));
                        arc.move_to(at(angle - 2.3));
                        arc.arc_to(point(radius, radius), px(0.), false, true, at(angle));
                        let ink = rgb(color).opacity(opacity);
                        if let Ok(path) = arc.build() {
                            w.paint_path(path, ink);
                        }
                        let dot =
                            Bounds::new(at(angle) - point(px(3.), px(3.)), size(px(6.), px(6.)));
                        w.paint_quad(fill(dot, ink).corner_radii(px(3.)));
                    },
                )
                .absolute()
                .inset_0(),
            )
        })
}

impl Workspace {
    pub(in crate::shell) fn log_open(&self, i: usize) -> bool {
        let d = &self.pages[i];
        d.orbit_visible() && d.activity.log.live_open && d.activity.disclosure().is_some()
    }

    pub(in crate::shell) fn orbit_panel(&self, i: usize, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .debug_selector(|| "orbit-log".into())
            .child(self.log_panel(i, cx))
    }

    pub(in crate::shell) fn orbit_header(
        &self,
        i: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        Sticky(
            self.persona_header(i, cx)
                .bg(rgb(BG))
                .block_mouse_except_scroll()
                .into_any_element(),
        )
    }

    fn persona_header(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[i];
        let a = &d.activity;
        let label = a.disclosure();
        let open = self.activity_visible(i) || a.log.live_open;
        let Some(s) = d.session.as_ref() else {
            return div();
        };
        #[cfg(target_os = "macos")]
        if self.desktop.embedded
            && !a.has_steps()
            && s.partial.is_none()
            && let Some(card) = progress::sandbox(&self.desktop.sandbox_prep, cx)
        {
            return div().flex().justify_center().px_6().py_1().child(card);
        }
        let live = a.live.as_ref().and_then(|id| a.runs.get(id));
        let queued = live.is_some_and(|r| r.show_queued(jiff::Timestamp::now()));
        let (_, wait, detail) = waiting_status(
            queued,
            d.extra["execution_backend"].as_str(),
            self.desktop.embedded,
        );
        let completed = a
            .active()
            .and_then(|(_, seq, r)| r.turns.get(&seq))
            .and_then(|calls| calls.last())
            .filter(|step| step.just_finished(jiff::Timestamp::now().as_second()))
            .map(|step| format!("Finished · {}", step.label()));
        let (phase, status) = if d.permissions.needs_attention() || s.proposal.is_some() {
            (Phase::Attention, "Waiting for your decision")
        } else if a.tool_running() {
            (
                Phase::Tools,
                a.running_step()
                    .map_or("Coordinating subagents", Step::heading),
            )
        } else if s.partial.as_ref().is_some_and(|s| !s.is_empty()) {
            (Phase::Stream, "Replying…")
        } else if let Some((_, info)) = live.and_then(|r| {
            r.reply
                .as_ref()
                .filter(|(seq, x)| Some(*seq) == r.active && x.kind != "thinking")
        }) {
            (Phase::Wait, info.phrase.as_str())
        } else {
            (Phase::Wait, completed.as_deref().or(detail).unwrap_or(wait))
        };
        let still = self.hub.appearance.still || cx.reduce_motion();
        let name = d.speaker(self.account.demo);
        let persona = d
            .extra
            .get("persona")
            .filter(|p| p.is_object())
            .or_else(|| self.portraits.get(&name))
            .unwrap_or(&Value::Null);
        let tint = character::orbit_color(persona, self.hub.appearance.contrast);
        let avatar = div()
            .debug_selector(|| "orbit-portrait".into())
            .size(px(46.))
            .flex_none()
            .relative()
            .flex()
            .justify_center()
            .items_center()
            .child(character::portrait(
                usize::MAX - i,
                &name,
                persona,
                vesper_client_scenes::character::ScCharacterState::Idle,
            ));
        let avatar = if phase.motion(still) {
            avatar
                .with_animation(
                    ("orbit", i),
                    Animation::new(Duration::from_millis(3600))
                        .repeat()
                        .with_max_fps(30.),
                    move |v, t| v.child(ring(tint, phase, t)),
                )
                .into_any_element()
        } else {
            avatar.child(ring(tint, phase, 0.)).into_any_element()
        };
        let inline_scene = if !open && !queued && self.pane_width >= 420. {
            match phase {
                Phase::Stream => a.stage.view(i, "writing-reply", still),
                Phase::Tools => {
                    let kind = a
                        .running_step()
                        .map_or("subagent", |step| step.scene.kind.as_str());
                    a.stage.view(i, kind, still)
                }
                Phase::Wait | Phase::Attention => None,
            }
        } else {
            None
        };
        let personal = self.personal_chat_view(i);
        let mut meta = Vec::new();
        if let Some((_, seq, r)) = a.active()
            && let Some(at) = r
                .started
                .get(&seq)
                .and_then(|s| jiff::Timestamp::from_second(*s).ok())
        {
            meta.push(
                at.to_zoned(jiff::tz::TimeZone::system())
                    .strftime("%H:%M")
                    .to_string(),
            );
        }
        let env = d.execution["backend"]
            .as_str()
            .unwrap_or_else(|| row::environment_of(&d.extra));
        if env != "not recorded" {
            meta.push(env.to_string())
        }
        if let Some(n) = d.extra["context_tokens"].as_u64() {
            meta.push(
                if let Some(cap) = d.extra["effective_auto_rollover_tokens"]
                    .as_u64()
                    .filter(|v| *v > 0)
                {
                    format!("{} / {}", row::compact_tokens(n), row::compact_tokens(cap))
                } else {
                    format!("{} tokens", row::compact_tokens(n))
                },
            )
        }
        let status = div()
            .truncate()
            .text_size(px(13.))
            .text_color(rgb(if phase == Phase::Tools {
                style::BLUE
            } else {
                MUTED
            }))
            .when(queued && detail.is_some(), |v| {
                v.debug_selector(|| "activity-strip-detail".into())
            })
            .child(status.to_owned());
        let head = div()
            .debug_selector(|| "orbit-header".into())
            .flex()
            .w_full()
            .max_w(px(self.hub.appearance.column()))
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(rgb(BORDER))
            .py_2()
            .child(inline_scene.unwrap_or(avatar))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name)
                            .when(!personal, |v| {
                                v.child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(rgb(MUTED))
                                        .child(meta.join(" · ")),
                                )
                            })
                            .when(personal && !meta.is_empty(), |v| {
                                let details = meta.join(" · ");
                                v.child(
                                    Button::new(("live-turn-details", i))
                                        .debug_selector(|| "live-turn-details".into())
                                        .small()
                                        .ghost()
                                        .icon(gpui_kit_assets::IconName::Ellipsis)
                                        .accessibility_label(format!(
                                            "Context and execution · {details}"
                                        ))
                                        .tooltip(details)
                                        .on_click(cx.listener(move |ws, _, w, cx| {
                                            if ws.nav.current() == i {
                                                ws.show_context(w, cx);
                                            }
                                        })),
                                )
                            }),
                    )
                    .child(status),
            )
            .when_some(label, |v, label| {
                v.child(
                    Button::new(("orbit-steps", i))
                        .small()
                        .accessibility_label(format!(
                            "{} work log, {label}",
                            if open { "Show current" } else { "Open" }
                        ))
                        .label(label)
                        .tooltip(if open {
                            "Show current activity".to_owned()
                        } else if let Some(call) = a.running_step() {
                            format!("Open work log · {}", call.live_detail())
                        } else {
                            "Open work log".to_owned()
                        })
                        .debug_selector(|| "orbit-steps".into())
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            if !ws.pages[i].dock_only && ws.nav.current() == i {
                                ws.show_activity(i, w, cx);
                                return;
                            }
                            let a = &mut ws.pages[i].activity;
                            a.log.live_open = !open;
                            if !open && a.log.scroll.max_offset().y == px(0.) {
                                a.log.scroll.scroll_to_bottom()
                            }
                            cx.notify();
                        })),
                )
            });
        div().flex().justify_center().flex_none().px_4().child(head)
    }
}

// Preserve the normal flow height. Only translate the painted header and its
// hit targets when this reply crosses the transcript's clipping edge.
struct Sticky(AnyElement);
impl Element for Sticky {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.0.request_layout(w, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        let dy = (w.content_mask().bounds.top() - bounds.top()).max(px(0.));
        w.with_element_offset(point(px(0.), dy), |w| self.0.prepaint(w, cx));
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        self.0.paint(w, cx)
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::*;
    #[test]
    fn orbit_motion_depends_only_on_phase_and_accessibility() {
        for phase in [Phase::Wait, Phase::Tools, Phase::Stream, Phase::Attention] {
            assert!(!phase.motion(true));
            assert_eq!(
                phase.motion(false),
                matches!(phase, Phase::Wait | Phase::Tools)
            );
        }
    }

    #[gpui::test]
    fn orbit_keeps_long_replies_readable_across_harnesses(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(1320.), px(780.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(false, w, cx);
                ws.hub.appearance.still = true;
                ws.hub.appearance.contrast = true;
                let d = &mut ws.pages[0];
                d.page.messages.truncate(1);
                d.meta.truncate(1);
                d.items.truncate(1);
                d.activity = Default::default();
                d.session.as_mut().unwrap().busy = true;
                d.editor
                    .update(cx, |editor, cx| editor.set_value("Keep this draft", w, cx));
                d.scroll.scroll_to_bottom();
                ws
            });
            workspace = Some(view.clone());
            gpui_component::Root::new(view, w, cx)
        });
        let view = workspace.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        for entry in crate::live::chat_catalog_fixture().as_array().unwrap() {
            let harness = entry["harness"].as_str().unwrap();
            ui.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    let d = &mut ws.pages[0];
                    d.options.harness = Some(harness.to_string());
                    d.session.as_mut().unwrap().error = None;
                    d.session.as_mut().unwrap().partial = None;
                    d.activity = Default::default();
                    cx.notify();
                })
            });
            ui.run_until_parked();
            assert!(ui.debug_bounds("orbit-portrait").is_some(), "{harness}");
            assert!(ui.debug_bounds("activity-scene").is_none(), "{harness}");
            ui.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    let d = &mut ws.pages[0];
                    d.activity.sample_log(true);
                    d.session.as_mut().unwrap().partial =
                        Some("A line of streamed text.\n\n".repeat(70));
                    d.scroll.scroll_to_bottom();
                    assert!(d.activity.tool_running());
                    cx.notify();
                })
            });
            ui.run_until_parked();
            let steps = ui
                .debug_bounds("orbit-steps")
                .expect("steps on sticky header");
            assert!(
                steps.top() > px(0.) && steps.bottom() < px(780.),
                "{harness}: {steps:?}"
            );
            ui.simulate_click(steps.center(), Default::default());
            ui.run_until_parked();
            let panel = ui.debug_bounds("orbit-log").expect("log beside reply");
            let head = ui.debug_bounds("orbit-header").expect("chat stays visible");
            assert!(panel.left() >= head.right());
            assert!(ui.debug_bounds("orbit-portrait").is_some());
            assert!(panel.contains(&ui.debug_bounds("activity-scene").unwrap().center()));
            ui.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    let d = &mut ws.pages[0];
                    d.activity.streaming = true;
                    assert!(!d.activity.tool_running());
                    assert_eq!(d.editor.read(cx).value().to_string(), "Keep this draft");
                    cx.notify();
                })
            });
            ui.run_until_parked();
            let click = |ui: &mut VisualTestContext, id: &'static str| {
                let target = ui
                    .debug_bounds(id)
                    .unwrap_or_else(|| panic!("missing {id}"));
                ui.simulate_click(target.center(), Default::default());
                ui.run_until_parked();
            };
            click(&mut ui, "current-activity");
            assert!(ui.debug_bounds("step-0").is_none());
            click(&mut ui, "orbit-steps");
            assert!(ui.debug_bounds("step-0").is_some());
            click(&mut ui, "inspector-rail-Goals");
            assert!(ui.debug_bounds("orbit-log").is_none());
            click(&mut ui, "inspector-rail-Activity");
            assert!(ui.debug_bounds("orbit-log").is_some());
            let close = ui.debug_bounds("inspector-close").unwrap();
            ui.simulate_click(close.center(), Default::default());
            ui.run_until_parked();
            assert!(ui.debug_bounds("orbit-log").is_none());
            ui.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    ws.pages[0].session.as_mut().unwrap().error = Some("Disconnected");
                    cx.notify();
                })
            });
            ui.run_until_parked();
            assert!(ui.debug_bounds("orbit-header").is_none());
        }
        ui.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let doc = &mut ws.pages[0];
                doc.session.as_mut().unwrap().busy = false;
                doc.activity.live = None;
                cx.notify();
            })
        });
        ui.run_until_parked();
        let rail = ui.debug_bounds("inspector-rail-Activity").unwrap();
        ui.simulate_click(rail.center(), Default::default());
        ui.run_until_parked();
        let row = ui
            .debug_bounds("work-header-0")
            .expect("finished turn remains available");
        assert!(ui.debug_bounds("step-0").is_none());
        ui.simulate_click(row.center(), Default::default());
        ui.run_until_parked();
        assert!(ui.debug_bounds("step-0").is_some());
    }
}

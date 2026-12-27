//! A live reply owns one motion cue: the ring around its portrait. What it is
//! doing reads from the rail under it, so its name line only says what it waits on.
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
}

pub(super) fn classify_run_turn_tier(
    run: &Run,
    seq: u64,
) -> vesper_client_store::turn_activity::TaTurnTier {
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
    /// What the live reply is doing, for its ring and the line after its name.
    fn live_phase(&self, i: usize) -> (Phase, Option<String>, bool) {
        let d = &self.pages[i];
        let a = &d.activity;
        let Some(s) = d.session.as_ref() else {
            return (Phase::Wait, None, false);
        };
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
        if d.permissions.needs_attention() || s.proposal.is_some() {
            (
                Phase::Attention,
                Some("Waiting for your decision".into()),
                false,
            )
        } else if let Some((_, tool)) = live.and_then(|r| {
            r.checking_tool
                .as_ref()
                .filter(|(seq, _)| Some(*seq) == r.active)
        }) {
            let label = if tool.trim().is_empty() {
                "Checking tool…".to_owned()
            } else {
                format!("Checking {tool}…")
            };
            (Phase::Wait, Some(label), false)
        } else if a.tool_running() {
            // The rail's running step says what.
            (Phase::Tools, None, false)
        } else if !s.current().is_empty() {
            (Phase::Stream, None, false)
        } else if let Some((_, info)) = live.and_then(|r| {
            r.reply
                .as_ref()
                .filter(|(seq, x)| Some(*seq) == r.active && x.kind != "thinking")
        }) {
            (Phase::Wait, Some(info.phrase.clone()), false)
        } else {
            let text = completed
                .or(detail.map(str::to_owned))
                .unwrap_or(wait.into());
            (Phase::Wait, Some(text), queued && detail.is_some())
        }
    }

    /// The live reply's portrait, ringed while it waits or works.
    pub(in crate::shell) fn live_avatar(
        &self,
        i: usize,
        id: usize,
        author: &str,
        diameter: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let d = &self.pages[i];
        let (phase, _, _) = self.live_phase(i);
        let still = self.hub.appearance.still || cx.reduce_motion();
        let persona = d
            .extra
            .get("persona")
            .filter(|p| p.is_object())
            .or_else(|| self.portraits.get(author))
            .unwrap_or(&Value::Null);
        let tint = character::orbit_color(persona, self.hub.appearance.contrast);
        let halo = move |t: f32| div().absolute().inset(px(-4.)).child(ring(tint, phase, t));
        let avatar = div()
            .debug_selector(|| "orbit-portrait".into())
            .size(px(diameter))
            .flex_none()
            .relative()
            .child(character::avatar(id, author, &d.extra, diameter));
        if phase.motion(still) {
            avatar
                .with_animation(
                    ("orbit", i),
                    Animation::new(Duration::from_millis(3600))
                        .repeat()
                        .with_max_fps(30.),
                    move |v, t| v.child(halo(t)),
                )
                .into_any_element()
        } else {
            avatar.child(halo(0.)).into_any_element()
        }
    }

    /// After the live reply's name: when it started, where it runs and how
    /// full its context is, then what it waits on. Working and writing need
    /// no words here; the rail and the text show them.
    pub(in crate::shell) fn live_status(&self, i: usize) -> AnyElement {
        let d = &self.pages[i];
        let a = &d.activity;
        let (phase, status, queued_detail) = self.live_phase(i);
        let mut meta = Vec::new();
        if !self.personal_chat_view(i) {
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
                    match d.extra["effective_auto_rollover_tokens"]
                        .as_u64()
                        .filter(|v| *v > 0)
                    {
                        Some(cap) => {
                            format!("{} / {}", row::compact_tokens(n), row::compact_tokens(cap))
                        }
                        None => format!("{} tokens", row::compact_tokens(n)),
                    },
                )
            }
        }
        div()
            .debug_selector(|| "live-status".into())
            .flex()
            .items_center()
            .gap_2()
            .min_w_0()
            .text_size(px(12.5))
            .font_weight(FontWeight::NORMAL)
            .when(!meta.is_empty(), |v| {
                v.child(div().text_color(rgb(style::SOFT)).child(meta.join(" · ")))
            })
            .children(status.map(|status| {
                div()
                    .truncate()
                    .text_color(rgb(if phase == Phase::Attention {
                        style::ORANGE
                    } else {
                        MUTED
                    }))
                    .when(queued_detail, |v| {
                        v.debug_selector(|| "activity-strip-detail".into())
                    })
                    .child(status)
            }))
            .into_any_element()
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
    fn the_running_step_stays_in_view_under_long_text_across_harnesses(cx: &mut TestAppContext) {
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
        let click = |ui: &mut VisualTestContext, id: &'static str| {
            let target = ui
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            ui.simulate_click(target.center(), Default::default());
            ui.run_until_parked();
        };
        for entry in crate::live::chat_catalog_fixture().as_array().unwrap() {
            let harness = entry["harness"].as_str().unwrap();
            ui.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    let d = &mut ws.pages[0];
                    d.options.harness = Some(harness.to_string());
                    let s = d.session.as_mut().unwrap();
                    s.error = None;
                    s.partial = None;
                    s.closed.clear();
                    d.activity = Default::default();
                    cx.notify();
                })
            });
            ui.run_until_parked();
            assert!(ui.debug_bounds("orbit-portrait").is_some(), "{harness}");
            assert!(ui.debug_bounds("activity-scene").is_none(), "{harness}");
            // A long passage, then a step: the passage is the step's note on
            // the rail, and the step runs under it, at the bottom.
            ui.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    let d = &mut ws.pages[0];
                    d.activity.sample_log(true);
                    let s = d.session.as_mut().unwrap();
                    let notes = d.activity.runs.get_mut("test").unwrap().notes.get_mut(&1);
                    let notes = notes.unwrap();
                    notes[2].text = "A line of streamed text.\n\n".repeat(70).trim_end().into();
                    s.closed = notes.iter().map(|note| note.text.clone()).collect();
                    let text = format!("{}\n\n", s.closed.join("\n\n"));
                    s.current_from = text.len();
                    s.partial = Some(text);
                    d.scroll.scroll_to_bottom();
                    assert!(d.activity.tool_running());
                    cx.notify();
                })
            });
            ui.run_until_parked();
            let step = ui.debug_bounds("step-5").expect("running step on the rail");
            assert!(
                step.top() > px(0.) && step.bottom() < px(780.),
                "{harness}: {step:?}"
            );
            assert!(ui.debug_bounds("note-1-2").is_some(), "{harness}");
            // The scene moved to the Work pane, next to the step it shows.
            click(&mut ui, "step-5");
            let pane = ui.debug_bounds("work-inspector").expect("step in the pane");
            let step = ui
                .debug_bounds("step-5")
                .expect("the step stays in the chat");
            assert!(pane.left() >= step.right(), "{harness}: {pane:?} {step:?}");
            assert!(pane.contains(&ui.debug_bounds("activity-scene").unwrap().center()));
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
            click(&mut ui, "inspector-rail-Goals");
            assert!(ui.debug_bounds("work-inspector").is_none());
            click(&mut ui, "inspector-close");
            ui.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    ws.pages[0].session.as_mut().unwrap().error = Some("Disconnected");
                    cx.notify();
                })
            });
            ui.run_until_parked();
            assert!(ui.debug_bounds("orbit-portrait").is_none(), "{harness}");
        }
    }
}

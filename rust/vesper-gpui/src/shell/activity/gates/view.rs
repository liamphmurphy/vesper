use super::*;
use gpui_kit_assets::IconName as Glyph;
use style::{BLUE, GREEN, LINE, ORANGE, RED, icon};
use vesper_client_chat::chat::pr_gate_pipeline::{
    CcChatPrGateCell as CellData, cc_chat_pr_gate_duration as duration, cc_chat_pr_gate_short_sha,
};

fn row() -> Div {
    div().flex().items_center().gap(px(7.)).min_w_0()
}

fn mono() -> Div {
    div()
        .font_family("Menlo")
        .text_size(px(11.))
        .text_color(rgb(MUTED))
}

fn column() -> Div {
    row()
        .gap_1()
        .w(relative(0.17))
        .min_w(px(68.))
        .max_w(px(110.))
        .flex_shrink_0()
}

fn chevron(open: bool) -> Div {
    div().flex_none().child(icon(
        if open {
            Glyph::ChevronDown
        } else {
            Glyph::ChevronRight
        },
        MUTED,
        13.,
    ))
}

fn tone_color(tone: Tone) -> u32 {
    match (tone, rgb(BG).r > 0.5) {
        (Tone::Passed, true) => 0x09774f,
        (Tone::Failed, true) => 0xc22b31,
        (Tone::Warning, true) => 0x985600,
        (Tone::Passed, false) => GREEN,
        (Tone::Failed, false) => RED,
        (Tone::Warning, false) => ORANGE,
        (Tone::Running, _) => BLUE,
        (Tone::Pending, _) => MUTED,
    }
}

pub(super) struct Card<'a> {
    gate: &'a Gate,
    page: usize,
    key: String,
    activity: &'a Activity,
    animate: bool,
    now: f64,
}

impl<'a> Card<'a> {
    pub fn new(
        gate: &'a Gate,
        page: usize,
        key: String,
        activity: &'a Activity,
        still: bool,
    ) -> Self {
        Self {
            gate,
            page,
            key,
            activity,
            animate: !still,
            now: jiff::Timestamp::now().as_millisecond() as f64 / 1000.,
        }
    }

    fn mark(&self, tone: Tone) -> AnyElement {
        let color = tone_color(tone);
        if tone == Tone::Running && self.animate {
            return gpui_component::spinner::Spinner::new()
                .with_size(px(15.))
                .color(rgb(color).into())
                .into_any_element();
        }
        let glyph = match tone {
            Tone::Running => Glyph::LoaderCircle,
            Tone::Passed => Glyph::Check,
            Tone::Failed => Glyph::X,
            Tone::Warning => Glyph::TriangleAlert,
            Tone::Pending => Glyph::Circle,
        };
        if matches!(tone, Tone::Passed | Tone::Failed) {
            return row()
                .flex_none()
                .size(px(14.))
                .rounded_full()
                .justify_center()
                .bg(rgb(color))
                .child(icon(glyph, SURFACE, 11.))
                .into_any_element();
        }
        icon(glyph, color, 15.).into_any_element()
    }

    fn disclosure(
        &self,
        name: &str,
        default: bool,
        cx: &mut Context<Workspace>,
    ) -> (Stateful<Div>, bool) {
        let key = format!("{}-{name}", self.key);
        let header_key = format!("{}-header-Passed", self.key);
        let pin = self.gate.hold.get() && !name.starts_with("header-");
        let open = self
            .activity
            .gate_toggles
            .get(&key)
            .copied()
            .unwrap_or(default);
        let page = self.page;
        let button = row()
            .id(SharedString::from(key.clone()))
            .debug_selector(|| format!("gate-{name}"))
            .cursor_pointer()
            .px(px(15.))
            .hover(|s| s.bg(rgb(TEXT).opacity(0.05)))
            .on_click(cx.listener(move |ws, _, _, cx| {
                let doc = &mut ws.pages[page];
                if pin {
                    doc.activity.gate_toggles.insert(header_key.clone(), true);
                }
                doc.activity.gate_toggles.insert(key.clone(), !open);
                doc.scroll.invalidate();
                cx.notify();
            }));
        (button, open)
    }

    fn subtitle(&self, open: bool) -> String {
        let g = self.gate;
        let p = &g.pipeline;
        let mut fields = Vec::new();
        if !open {
            if p.cached_count > 0 {
                fields.push(format!("{} cached", p.cached_count))
            }
            if let Some(push) = self.push_label() {
                fields.push(push.into())
            }
            if p.deferred_count > 0 {
                fields.push(format!("{} on CI", p.deferred_count))
            }
        }
        if fields.is_empty() {
            fields.extend(g.current.branch.clone().filter(|v| !v.is_empty()));
            fields.extend(cc_chat_pr_gate_short_sha(g.current.head_sha.clone()));
        }
        fields.join(" · ")
    }

    fn push_label(&self) -> Option<&'static str> {
        match self.gate.push.as_deref()? {
            "pending" => Some("Awaiting approval"),
            "pushing" => Some("Pushing"),
            "pushed" => Some("Pushed"),
            "failed" => Some("Push failed"),
            "declined" => Some("Declined"),
            _ => None,
        }
    }

    pub fn render(&self, cx: &mut Context<Workspace>) -> Div {
        let g = self.gate;
        let (tone, result) = g.verdict();
        let color = tone_color(tone);
        let (header, open) = self.disclosure(
            &format!("header-{tone:?}"),
            tone != Tone::Passed || g.hold.get(),
            cx,
        );
        let subtitle = self.subtitle(open);
        let glyph = match tone {
            Tone::Failed => Glyph::CircleX,
            Tone::Warning => Glyph::TriangleAlert,
            _ => Glyph::ShieldCheck,
        };
        let header = header
            .py(px(15.))
            .rounded_t(px(13.))
            .when(!open, |v| v.rounded_b(px(13.)))
            .gap(px(10.))
            .bg(linear_gradient(
                100.,
                linear_color_stop(rgb(color).opacity(0.08), 0.),
                linear_color_stop(rgb(color).opacity(0.), 0.8),
            ))
            .child(
                row()
                    .flex_none()
                    .justify_center()
                    .size(px(38.))
                    .rounded(px(11.))
                    .bg(rgb(color).opacity(0.12))
                    .child(icon(glyph, color, 24.)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .child("PR gates"),
                    )
                    .when(!subtitle.is_empty(), |d| {
                        d.child(
                            row()
                                .gap_1()
                                .mt(px(2.))
                                .when(open && g.current.branch.is_some(), |v| {
                                    v.child(icon(Glyph::GitBranch, MUTED, 12.))
                                })
                                .child(mono().truncate().child(subtitle)),
                        )
                    }),
            )
            .child(
                div()
                    .text_color(rgb(color))
                    .bg(rgb(color).opacity(0.12))
                    .rounded_full()
                    .font_weight(FontWeight::SEMIBOLD)
                    .px(px(9.))
                    .py(px(4.))
                    .text_size(px(12.))
                    .child(result),
            )
            .child(chevron(open));
        let panel = div()
            .w_full()
            .min_w_0()
            .my_1()
            .bg(rgb(SURFACE))
            .text_color(rgb(TEXT))
            .rounded(px(14.))
            .border_1()
            .border_color(if matches!(tone, Tone::Failed | Tone::Warning) {
                rgb(color).opacity(0.45)
            } else {
                rgb(BORDER)
            })
            .text_size(px(13.))
            .overflow_hidden()
            .child(header);
        if !open {
            return panel;
        }
        let body = self.body(cx, color);
        if g.hold.get()
            && self.animate
            && !self
                .activity
                .gate_toggles
                .contains_key(&format!("{}-header-Passed", self.key))
        {
            let height = 170. + 36. * g.pipeline.rows.len() as f32;
            return panel.child(body.overflow_hidden().with_animation(
                SharedString::from(format!("{}-fold", self.key)),
                Animation::new(Duration::from_millis(900)),
                move |body, t| {
                    let remaining = 1. - style::ease_out_cubic(((t - 0.75) * 4.).clamp(0., 1.));
                    body.max_h(px(height * remaining)).opacity(remaining)
                },
            ));
        }
        panel.child(body)
    }

    fn body(&self, cx: &mut Context<Workspace>, color: u32) -> Div {
        let g = self.gate;
        let mut panel = div().child(self.stages());
        if g.current.is_running() {
            let percent = g.progress();
            panel = panel.child(
                div()
                    .bg(rgb(LINE))
                    .h(px(3.))
                    .child(div().h_full().w(relative(percent)).bg(rgb(color))),
            );
        }
        if let Some(reason) = &g.pipeline.miss_reason {
            panel = panel.child(
                div()
                    .px_4()
                    .pt_2()
                    .text_xs()
                    .text_color(rgb(tone_color(Tone::Warning)))
                    .child(reason.clone()),
            );
        }
        panel = panel.child(
            row()
                .px(px(15.))
                .h(px(34.))
                .pt_1()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child(div().flex_1().child("GATE"))
                .child(column().child("SELF-CHECK"))
                .child(column().child("STAGING"))
                .child(div().w(px(13.))),
        );
        let group = g.pipeline.fast_passed_count;
        let mut show_fast = true;
        if group > 0 {
            let (button, open) = self.disclosure("quick", false, cx);
            show_fast = open;
            let total = g.pipeline.fast_passed_duration_ms.map(duration);
            let (first, second) = if g.current.is_staging() {
                let original = g.original.as_ref().and_then(|s| {
                    s.checks
                        .iter()
                        .filter(|c| g.quick_id(&c.id))
                        .filter_map(|c| c.duration_ms)
                        .reduce(|a, b| a + b)
                });
                (original.map(duration), total)
            } else {
                (total, None)
            };
            panel = panel.child(
                button
                    .h(px(36.))
                    .child(
                        row()
                            .flex_1()
                            .child(self.mark(Tone::Passed))
                            .child(div().truncate().child("Quick checks"))
                            .child(
                                div()
                                    .rounded_md()
                                    .px_1()
                                    .text_color(rgb(MUTED))
                                    .bg(rgb(TEXT).opacity(0.08))
                                    .text_size(px(11.))
                                    .child(group.to_string()),
                            ),
                    )
                    .children([first, second].map(|time| {
                        column().child(mono().child(time.unwrap_or_else(|| "—".into())))
                    }))
                    .child(chevron(open)),
            );
        }
        for quick in [true, false] {
            if quick && !show_fast {
                continue;
            }
            for (check, r) in g.current.checks.iter().zip(&g.pipeline.rows) {
                if r.is_deferred || g.quick(check) != quick {
                    continue;
                }
                let state = r
                    .staging
                    .as_ref()
                    .or(r.self_check.as_ref())
                    .expect("gate has a stage");
                let (button, expanded) = self.disclosure(
                    &format!("{}-{:?}", r.id, state.tone),
                    matches!(state.tone, Tone::Running | Tone::Failed | Tone::Warning),
                    cx,
                );
                let name = match r.name.as_str() {
                    "Build / typecheck passes" => "Build & typecheck",
                    "Lint & format clean" => "Lint & format",
                    "Tests pass" => "Tests",
                    _ => &r.name,
                };
                let label = row()
                    .flex_1()
                    .when(quick, |d| d.pl(px(22.)).text_xs().text_color(rgb(MUTED)))
                    .child(self.mark(state.tone))
                    .child(div().truncate().child(name.to_owned()));
                panel = panel.child(
                    button
                        .h(px(if quick { 30. } else { 36. }))
                        .child(label)
                        .child(self.cell(
                            r.self_check.as_ref(),
                            if g.current.is_staging() {
                                None
                            } else {
                                Some(check)
                            },
                        ))
                        .child(self.cell(r.staging.as_ref(), Some(check)))
                        .child(chevron(expanded)),
                );
                if expanded {
                    panel = panel.child(self.output(details(check), state.tone));
                }
            }
        }
        let p = &g.pipeline;
        if p.deferred_count > 0 || p.cached_count > 0 {
            let mut footer = row()
                .mt_2()
                .border_t_1()
                .border_color(rgb(LINE))
                .text_color(rgb(MUTED))
                .text_xs();
            let (button, expanded) = self.disclosure("ci", false, cx);
            if p.deferred_count > 0 {
                let label = if p.deferred_count == 1 {
                    "1 check deferred to CI".into()
                } else {
                    format!("{} checks deferred to CI", p.deferred_count)
                };
                footer = footer.child(
                    button
                        .flex_1()
                        .py(px(11.))
                        .child(icon(Glyph::CloudUpload, MUTED, 15.))
                        .child(div().truncate().child(label))
                        .child(chevron(expanded)),
                );
            }
            if p.cached_count > 0 {
                footer = footer.child(
                    row()
                        .flex_none()
                        .px(px(15.))
                        .py(px(11.))
                        .child(icon(Glyph::Zap, MUTED, 14.))
                        .child(format!("{} cached", p.cached_count)),
                );
            }
            panel = panel.child(footer);
            if expanded && p.deferred_count > 0 {
                panel = panel.child(self.output(p.deferred_names.join("\n"), Tone::Pending))
            }
        } else {
            panel = panel.pb_2()
        }
        panel
    }

    fn cell(&self, cell: Option<&CellData>, check: Option<&Check>) -> Div {
        let Some(c) = cell else {
            return column().child(mono().child("—"));
        };
        if c.reused {
            return column()
                .child(icon(Glyph::Zap, tone_color(Tone::Passed), 12.))
                .child(
                    mono()
                        .text_color(rgb(tone_color(Tone::Passed)))
                        .child("Cached"),
                );
        }
        let text = match c.tone {
            Tone::Failed => "Failed".into(),
            Tone::Warning => "Error".into(),
            Tone::Running => check
                .and_then(|c| c.live_duration_ms(self.now))
                .map(duration)
                .unwrap_or_else(|| "Running".into()),
            _ => c
                .label
                .trim_start_matches("re-checked · ")
                .replace(".0s", "s"),
        };
        column().child(mono().truncate().child(text))
    }

    fn output(&self, text: String, tone: Tone) -> Div {
        mono()
            .mx(px(15.))
            .mb_2()
            .p_2()
            .rounded_lg()
            .bg(rgb(BG))
            .line_height(px(17.))
            .when(
                matches!(tone, Tone::Failed | Tone::Warning | Tone::Running),
                |d| d.text_color(rgb(tone_color(tone))),
            )
            .child(text)
    }

    fn stages(&self) -> Div {
        let g = self.gate;
        let mut path = row()
            .py(px(12.))
            .px(px(15.))
            .border_y_1()
            .border_color(rgb(LINE))
            .bg(rgb(TEXT).opacity(0.035))
            .text_xs();
        for (i, s) in g.pipeline.stages.iter().enumerate() {
            if i > 0 {
                let passed =
                    g.pipeline.stages[i - 1].tone == Tone::Passed && s.tone == Tone::Passed;
                path = path.child(div().flex_1().min_w(px(6.)).h(px(1.)).bg(if passed {
                    rgb(tone_color(Tone::Passed)).opacity(0.48)
                } else {
                    rgb(BORDER)
                }));
            }
            let time = match s.id.as_str() {
                "self_check" => {
                    if g.current.is_staging() {
                        g.original.as_ref()
                    } else {
                        Some(&g.current)
                    }
                }
                "staging" if g.current.is_staging() => Some(&g.current),
                _ => None,
            }
            .and_then(|state| state.duration_ms)
            .filter(|&ms| ms > 0)
            .map(duration);
            let title = if s.id == "staging" && !g.pipeline.has_self_check {
                "Staging"
            } else {
                s.title
                    .split_once('·')
                    .map_or(s.title.as_str(), |(_, t)| t.trim())
            };
            let detail = if s.id == "push" {
                match self.gate.push.as_deref() {
                    Some("pushed") => Some("Done".into()),
                    Some("failed") => Some("Failed".into()),
                    Some("pushing") => None,
                    _ if matches!(s.tone, Tone::Failed | Tone::Warning)
                        || g.pipeline.code_failed_count > 0
                        || g.pipeline.is_inconclusive =>
                    {
                        Some("Blocked".into())
                    }
                    _ => self.push_label().map(String::from),
                }
            } else {
                time
            };
            path = path.child(
                row()
                    .id(SharedString::from(format!("{}-stage-{i}", self.key)))
                    .gap_1()
                    .child(self.mark(s.tone))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(s.tone == Tone::Pending, |d| d.text_color(rgb(MUTED)))
                            .child(title.to_owned()),
                    )
                    .children(detail.map(|t| mono().truncate().child(t))),
            );
        }
        path
    }
}

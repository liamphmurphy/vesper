//! The composer's agent mode pill: what the agent may do without asking
//! (Plan, Ask, Auto, Allow all), one control beside persona and model. The
//! header's execution pill says only where the chat runs.
use super::*;
use serde_json::json;
use vesper_client_chat::chat::agent_modes::{
    CcAgentMode as AgentMode, cc_agent_mode, cc_agent_mode_meta, cc_agent_mode_next,
    cc_agent_mode_update, cc_agent_modes,
};
use vesper_client_chat::chat::execution_display::cc_host_approval_mode;

/// The text and background roles a mode paints the pill and the panel in.
fn tint(mode: AgentMode) -> Option<(u32, u32)> {
    match mode {
        AgentMode::Plan => Some((hig::GREEN, hig::POSITIVE)),
        AgentMode::Ask => None,
        AgentMode::Auto => Some((hig::VIOLET, hig::SELECTED)),
        AgentMode::AllowAll => Some((hig::ORANGE, hig::CAUTION)),
    }
}

fn glyph(mode: AgentMode) -> Glyph {
    match mode {
        AgentMode::Plan => Glyph::ClipboardList,
        AgentMode::Ask => Glyph::Pencil,
        AgentMode::Auto => Glyph::Sparkles,
        AgentMode::AllowAll => Glyph::Zap,
    }
}

impl Workspace {
    /// The chat's mode and whether its turns run on the person's machine;
    /// `None` before a saved chat's execution settings have loaded. A draft
    /// shows what its chat will start with.
    pub(super) fn agent_mode(&self, i: usize) -> Option<(AgentMode, bool)> {
        let d = &self.pages[i];
        let draft;
        let execution = if d.existing.is_some() {
            &d.execution
        } else {
            draft = self.draft_chat_execution(i)?;
            &draft
        };
        let backend = execution["backend"].as_str()?;
        let host = matches!(backend, "host" | "contained");
        let approval = cc_host_approval_mode(
            execution["approval_mode"]
                .as_str()
                .unwrap_or("prompt")
                .to_owned(),
        );
        Some((
            cc_agent_mode(execution["plan_mode"] == true, approval, host),
            host,
        ))
    }

    /// The execution settings a chat started from draft `i` gets: its
    /// space's default backend and approval mode (a chat outside a space
    /// runs in a microVM), with the mode picked on the draft. `None` while
    /// the space hasn't loaded.
    pub(in crate::shell) fn draft_chat_execution(&self, i: usize) -> Option<Value> {
        let d = &self.pages[i];
        let (backend, approval) = match d.space_id.as_deref() {
            None => ("microvm", "prompt"),
            Some(id) => {
                let space = self.space_view.get("space");
                if space["id"].as_str() != Some(id) {
                    return None;
                }
                let backend = if space["host_locked"] == true {
                    "microvm"
                } else {
                    space["default_backend"].as_str().unwrap_or("microvm")
                };
                (
                    backend,
                    space["host_approval_mode"].as_str().unwrap_or("prompt"),
                )
            }
        };
        Some(json!({
            "backend": backend,
            "approval_mode": d.options.approval.as_deref().unwrap_or(approval),
            "plan_mode": d.options.plan == Some(true),
        }))
    }

    /// Picks `mode` for the chat's next turn. Allow all lasts for the whole
    /// chat, so the person confirms it first; the safe answer holds focus.
    pub(super) fn choose_agent_mode(
        &mut self,
        i: usize,
        mode: AgentMode,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((current, host)) = self.agent_mode(i) else {
            return;
        };
        let meta = cc_agent_mode_meta(mode, host);
        let d = &self.pages[i];
        if mode == current || meta.unavailable.is_some() || d.mutating || d.archived {
            return;
        }
        let chat = d.existing.clone();
        if !meta.confirm {
            self.set_agent_mode(i, chat.as_deref(), mode, host, w, cx);
            return;
        }
        let answer = w.prompt(
            PromptLevel::Warning,
            "Allow all in this chat?",
            Some(&format!(
                "{} will run every command on this machine without asking, until you change it. Sudo still asks.",
                d.speaker(self.account.demo)
            )),
            &["Cancel", "Allow all"],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            if matches!(answer.await, Ok(1)) {
                let _ = this.update_in(cx, |this, w, cx| {
                    if this.pages.get(i).map(|d| d.existing.as_deref()) == Some(chat.as_deref()) {
                        this.set_agent_mode(i, chat.as_deref(), mode, host, w, cx);
                    }
                });
            }
        })
        .detach();
    }

    /// A saved chat saves the mode; a draft keeps it for the chat it starts:
    /// Plan rides on the first message, an approval mode is set just before.
    fn set_agent_mode(
        &mut self,
        i: usize,
        chat: Option<&str>,
        mode: AgentMode,
        host: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(chat) = chat {
            self.apply_agent_mode(i, chat, mode, host, w, cx);
            return;
        }
        let update = cc_agent_mode_update(mode, host);
        let d = &mut self.pages[i];
        d.options.plan = update.plan_mode.then_some(true);
        d.options.approval = update.approval_mode;
        d.editor.update(cx, |s, cx| s.focus(w, cx));
        cx.notify();
    }

    fn apply_agent_mode(
        &mut self,
        i: usize,
        chat: &str,
        mode: AgentMode,
        host: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let update = cc_agent_mode_update(mode, host);
        let mut body = json!({ "plan_mode": update.plan_mode });
        if let Some(approval) = update.approval_mode {
            body["approval_mode"] = json!(approval);
        }
        // Shown at once; the server's answer replaces it, or this comes back.
        let d = &mut self.pages[i];
        let before = d.execution.clone();
        d.execution["plan_mode"] = json!(update.plan_mode);
        if let Some(approval) = body.get("approval_mode") {
            d.execution["approval_mode"] = approval.clone();
        }
        self.update_execution(i, chat, body, before, w, cx);
        self.pages[i].editor.update(cx, |s, cx| s.focus(w, cx));
        cx.notify();
    }

    /// ⇧⇥ in the draft: Plan → Ask → Auto. It never lands on Allow all.
    pub(super) fn cycle_agent_mode(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let d = &self.pages[i];
        if d.editor
            .update(cx, |s, cx| s.marked_text_range(w, cx).is_some())
            || d.context_menu_open(cx)
        {
            cx.propagate();
            return;
        }
        let Some((mode, host)) = self.agent_mode(i) else {
            cx.propagate();
            return;
        };
        cx.stop_propagation();
        self.choose_agent_mode(i, cc_agent_mode_next(mode, host), w, cx);
    }

    pub(super) fn agent_mode_button(
        &self,
        i: usize,
        compact: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (active, host) = self.agent_mode(i)?;
        let d = &self.pages[i];
        let meta = cc_agent_mode_meta(active, host);
        let owner = cx.weak_entity();
        let editor = d.editor.entity_id();
        let still = self.hub.appearance.still || cx.reduce_motion();
        let (fg, bg) = tint(active).unwrap_or((MUTED, hig::HOVER));
        let button = Button::new(("agent-mode", i))
            .small()
            .ghost()
            .rounded_full()
            .debug_selector(|| "agent-mode".into())
            .accessibility_label(format!(
                "What {} may do: {}",
                d.speaker(self.account.demo),
                meta.label
            ))
            .tooltip(format!("{} · {} (⇧⇥)", meta.label, meta.hint))
            .disabled(d.mutating || d.archived || d.deleted)
            .bg(rgb(bg))
            .text_color(rgb(fg))
            .font_weight(FontWeight::SEMIBOLD)
            .child(hig::icon(glyph(active), fg, 13.))
            .when(!compact || active == AgentMode::Plan, |b| {
                b.child(meta.short)
            })
            .child(Icon::new(IconName::ChevronDown).size(px(12.)));
        Some(
            bubble::popup(
                ("agent-modes", i),
                true,
                button,
                still,
                move |state, w, _| {
                    let list =
                        div()
                            .id("agent-mode-choices")
                            .children(cc_agent_modes().into_iter().map(|mode| {
                                let item = cc_agent_mode_meta(mode, host);
                                let popup = state.clone();
                                let owner = owner.clone();
                                let (color, _) = tint(mode).unwrap_or((MUTED, hig::HOVER));
                                let key = format!("agent-mode-{mode:?}");
                                let hint = item.unavailable.clone().unwrap_or(item.hint.clone());
                                Button::new(SharedString::from(key.clone()))
                                    .debug_selector(move || key.clone())
                                    .ghost()
                                    .small()
                                    .w_full()
                                    .h_auto()
                                    .py_2()
                                    .justify_start()
                                    .disabled(item.unavailable.is_some())
                                    .accessibility_label(format!("{} · {hint}", item.label))
                                    .when(mode == active, |b| b.bg(rgb(hig::SELECTED)))
                                    .child(hig::icon(glyph(mode), color, 15.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .items_start()
                                            .child(div().text_color(rgb(color)).child(item.label))
                                            .child(
                                                div()
                                                    .whitespace_normal()
                                                    .text_xs()
                                                    .text_color(rgb(MUTED))
                                                    .child(hint),
                                            ),
                                    )
                                    .when(mode == active, |b| b.child(Icon::new(IconName::Check)))
                                    .on_click(move |_, w, cx| {
                                        bubble::dismiss(&popup, w, cx);
                                        let _ = owner.update(cx, |ws, cx| {
                                            if ws
                                                .pages
                                                .get(i)
                                                .is_some_and(|d| d.editor.entity_id() == editor)
                                            {
                                                ws.choose_agent_mode(i, mode, w, cx)
                                            }
                                        });
                                    })
                            }));
                    div()
                        .w(rems(21.)
                            .to_pixels(w.rem_size())
                            .min(w.viewport_size().width - px(40.)))
                        .child(bubble::header("What the agent may do", state))
                        .child(list)
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("⇧⇥ cycles Plan, Ask and Auto. Allow all is only set here."),
                        )
                },
            )
            .into_any_element(),
        )
    }

    /// The panel's border color while a mode other than Ask is on.
    pub(super) fn agent_mode_tint(&self, i: usize) -> Option<u32> {
        self.agent_mode(i)
            .and_then(|(mode, _)| tint(mode))
            .map(|(fg, _)| fg)
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[path = "agent_mode_tests.rs"]
mod tests;

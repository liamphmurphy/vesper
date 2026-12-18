use super::*;

mod appearance;
mod templates;

#[derive(Default)]
pub(super) struct State {
    pub(super) fields: Option<[Entity<InputState>; 3]>,
    pub(super) upload_error: Option<String>,
    pub(super) persona: String,
    pub(super) expanded: bool,
    pub(super) gates: bool,
    palette_focus: Option<FocusHandle>,
    palette_edit_dark: Option<bool>,
    palette_token: Option<String>,
    palette_advanced: bool,
    palette_hex: Option<Entity<InputState>>,
    palette_error: Option<String>,
    template_space: String,
    template_persona: String,
}

impl State {
    pub(super) fn leave(&mut self) {
        self.fields = None;
        self.palette_focus = None;
        self.palette_hex = None;
        self.palette_error = None;
        self.upload_error = None;
    }
}

impl Workspace {
    pub(super) fn focus_palette(&mut self, w: &mut Window, cx: &mut Cx) {
        let handle = cx.focus_handle();
        w.focus(&handle, cx);
        self.hub.tools.prefs.personal.palette_focus = Some(handle);
    }
    pub(in crate::shell) fn leave_settings(&mut self) {
        self.hub.tools.prefs.personal.leave();
    }
    pub(super) fn personal_pane(&self, page: &'static str, cx: &Cx) -> Div {
        match page {
            "you" => self.profile_settings(cx),
            "appearance" => self.personal_appearance(cx),
            "memory" => pref_body()
                .child(self.pref_tabs(&["Recall sources", "Saved memories", "Import & export"], cx))
                .child(match self.pref_tab() {
                    1 if self
                        .hub
                        .tools
                        .prefs
                        .target
                        .as_ref()
                        .is_some_and(|t| t.memory_focus_id.is_some()) =>
                    {
                        self.resource_list("memory", cx)
                    }
                    1 => stack()
                        .gap_3()
                        .child(self.pref_filter(cx))
                        .child(self.resource_list("memory", cx)),
                    2 if host::managed() => pref_group().child(
                        pref_row()
                            .child(setting(
                                "Import & export",
                                "Move saved memories between devices or export a copy.",
                            ))
                            .child(pref_button(link(
                                "manage-memory",
                                "Manage memory ↗",
                                cx,
                                |s, _, cx| s.pref_editor("memory", cx),
                            ))),
                    ),
                    2 => muted("Memory import and export are available in the Mac app."),
                    _ => self.recall_settings(cx),
                }),
            "prompt-templates" => self.templates_pane(cx),
            "personas" => self.personas_pane(cx),
            "sign-in" => self.owner_settings(cx),
            _ => div(),
        }
    }
}

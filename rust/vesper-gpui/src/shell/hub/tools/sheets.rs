//! Short, account-local decisions shared by the transcript, inspector and document editors.
//! The same sheet stays open on failure. A late response cannot close a newer sheet.
use super::*;
type Action = Rc<dyn Fn(&mut Workspace, &[String], &mut Window, &mut Cx) -> Result<(), String>>;
type Cancel = Box<dyn FnOnce(&mut Workspace, &mut Window, &mut Cx)>;
enum Control {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
    Options(Vec<(String, String)>, Vec<String>, bool),
}
#[derive(Default)]
pub(in crate::shell) struct Sheet {
    title: String,
    detail: String,
    controls: Vec<(String, Control)>,
    actions: Vec<(String, Action)>,
    cancel: Option<(&'static str, Cancel)>,
    error: Option<String>,
    pub(super) busy: bool,
    pub(super) token: Rc<()>,
    focus: Option<FocusHandle>,
    pub(super) image: Option<std::sync::Arc<RenderImage>>,
    paths: HashMap<usize, (bool, bool)>,
    passages: Vec<usize>,
    swatches: HashMap<String, Vec<u32>>,
}
impl Sheet {
    pub(in crate::shell) fn new(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            detail: detail.into(),
            ..Default::default()
        }
    }
    pub(in crate::shell) fn line(
        mut self,
        name: &str,
        value: impl Into<String>,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Self {
        let value = value.into();
        self.controls.push((
            name.into(),
            Control::Line(cx.new(|cx| InputState::new(w, cx).default_value(value))),
        ));
        self
    }
    pub(super) fn path(
        mut self,
        name: &str,
        files: bool,
        dirs: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Self {
        self.paths.insert(self.controls.len(), (files, dirs));
        self.line(name, "", w, cx)
    }
    pub(super) fn secret(mut self, name: &str, w: &mut Window, cx: &mut Cx) -> Self {
        self.controls.push((
            name.into(),
            Control::Line(cx.new(|cx| InputState::new(w, cx).masked(true))),
        ));
        self
    }
    pub(in crate::shell) fn area(
        mut self,
        name: &str,
        value: impl Into<String>,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Self {
        let value = value.into();
        self.controls.push((
            name.into(),
            Control::Area(cx.new(|cx| TextareaState::new(w, cx).rows(5).default_value(value))),
        ));
        self
    }
    pub(in crate::shell) fn passage(mut self, value: String, w: &mut Window, cx: &mut Cx) -> Self {
        self.passages.push(self.controls.len());
        self.area("Select a passage or use all text", value, w, cx)
    }
    pub(in crate::shell) fn choices(
        mut self,
        name: &str,
        options: Vec<(String, String)>,
        selected: Vec<String>,
        multi: bool,
    ) -> Self {
        self.controls
            .push((name.into(), Control::Options(options, selected, multi)));
        self
    }
    pub(in crate::shell) fn pick(self, name: &str, options: &[&str], default: &str) -> Self {
        self.choices(
            name,
            options
                .iter()
                .map(|x| (x.to_string(), x.to_string()))
                .collect(),
            vec![default.into()],
            false,
        )
    }
    pub(super) fn swatches(mut self, colors: HashMap<String, Vec<u32>>) -> Self {
        self.swatches = colors;
        self
    }
    pub(in crate::shell) fn on_cancel(
        mut self,
        label: &'static str,
        cancel: impl FnOnce(&mut Workspace, &mut Window, &mut Cx) + 'static,
    ) -> Self {
        self.cancel = Some((label, Box::new(cancel)));
        self
    }
    pub(in crate::shell) fn action(
        mut self,
        name: impl Into<String>,
        action: impl Fn(&mut Workspace, &[String], &mut Window, &mut Cx) -> Result<(), String> + 'static,
    ) -> Self {
        self.actions.push((name.into(), Rc::new(action)));
        self
    }
}
impl Workspace {
    pub(in crate::shell) fn show_sheet(&mut self, mut sheet: Sheet, w: &mut Window, cx: &mut Cx) {
        let focus = cx.focus_handle();
        match sheet.controls.first() {
            Some((_, Control::Line(input))) => input.update(cx, |e, cx| e.focus(w, cx)),
            Some((_, Control::Area(input))) => input.update(cx, |e, cx| e.focus(w, cx)),
            _ => w.focus(&focus, cx),
        }
        sheet.focus = Some(focus);
        self.hub.tools.sheet = Some(sheet);
        cx.notify()
    }
    pub(in crate::shell) fn close_sheet(&mut self, cx: &mut Cx) {
        self.hub.tools.sheet = None;
        cx.notify()
    }
    pub(super) fn dismiss_sheet(&mut self, w: &mut Window, cx: &mut Cx) {
        let cancel = self.hub.tools.sheet.take().and_then(|sh| sh.cancel);
        w.focus(&self.focus, cx);
        if let Some((_, cancel)) = cancel {
            cancel(self, w, cx);
        }
        cx.notify()
    }
    pub(in crate::shell) fn sheet_error(&mut self, e: impl Into<String>, cx: &mut Cx) {
        if let Some(sheet) = &mut self.hub.tools.sheet {
            sheet.error = Some(e.into());
            sheet.busy = false;
        }
        cx.notify()
    }
    pub(in crate::shell) fn sheet_request(
        &mut self,
        m: Method,
        path: String,
        body: Option<Value>,
        w: &mut Window,
        cx: &mut Cx,
        then: impl FnOnce(&mut Workspace, Value, &mut Window, &mut Cx) + 'static,
    ) {
        let Some(sheet) = &mut self.hub.tools.sheet else {
            return;
        };
        if sheet.busy {
            return;
        }
        sheet.busy = true;
        let token = sheet.token.clone();
        self.request(m, path, body, w, cx, move |s, r, w, cx| {
            let Some(sh) = s
                .hub
                .tools
                .sheet
                .as_mut()
                .filter(|x| Rc::ptr_eq(&x.token, &token))
            else {
                return;
            };
            sh.busy = false;
            match r {
                Ok(v) => then(s, v, w, cx),
                Err(e) => s.sheet_error(e, cx),
            }
        });
        cx.notify()
    }
    pub(in crate::shell) fn submit_sheet(&mut self, k: usize, w: &mut Window, cx: &mut Cx) {
        let Some(sh) = &mut self.hub.tools.sheet else {
            return;
        };
        if sh.busy {
            return;
        }
        sh.error = None;
        let Some((_, action)) = sh.actions.get(k) else {
            return;
        };
        let action = action.clone();
        let values: Vec<String> = sh
            .controls
            .iter()
            .enumerate()
            .map(|(index, (_, c))| match c {
                Control::Line(i) => i.read(cx).value().to_string(),
                Control::Area(i) => {
                    let e = i.read(cx);
                    let text = e.value().to_string();
                    if sh.passages.contains(&index)
                        && let Some(selected) =
                            text.get(e.selected_range()).filter(|s| !s.is_empty())
                    {
                        selected.into()
                    } else {
                        text
                    }
                }
                Control::Options(_, v, _) => v.join("\n"),
            })
            .collect();
        if let Err(e) = action(self, &values, w, cx) {
            self.sheet_error(e, cx)
        }
        cx.notify()
    }
    pub(in crate::shell) fn sheet_open(&self) -> bool {
        self.hub.tools.sheet.is_some()
    }
    /// Native subviews paint above GPUI overlays, so they step aside for any decision.
    pub(in crate::shell) fn native_covered(&self) -> bool {
        self.prompting || self.sheet_open()
    }
    pub(in crate::shell) fn sheet_view(&self, cx: &Cx) -> Option<Div> {
        let sh = self.hub.tools.sheet.as_ref()?;
        let mut body = stack().gap_3().child(heading(sh.title.clone()));
        if !sh.detail.is_empty() {
            body = body.child(div().child(sh.detail.clone()))
        }
        if let Some(image) = &sh.image {
            body = body.child(hig::preview(image.clone(), 210.))
        }
        for (i, (name, c)) in sh.controls.iter().enumerate() {
            body = body.child(label(name.clone()));
            body = match c {
                Control::Line(e) => {
                    let input = Input::new(e).aria_label(name.clone()).disabled(sh.busy);
                    if let Some(&(files, directories)) = sh.paths.get(&i) {
                        let token = sh.token.clone();
                        let input_state = e.clone();
                        body.child(
                            row().child(div().flex_1().min_w_0().child(input)).child(
                                link(("browse", i), "Choose…", cx, move |_, w, cx| {
                                    let result = cx.prompt_for_paths(gpui::PathPromptOptions {
                                        files,
                                        directories,
                                        multiple: false,
                                        prompt: Some("Choose".into()),
                                    });
                                    let token = token.clone();
                                    let input = input_state.clone();
                                    cx.spawn_in(w, async move |weak, cx| {
                                        if let Ok(Ok(Some(paths))) = result.await
                                            && let Some(path) =
                                                paths.first().and_then(|p| p.to_str())
                                        {
                                            let _ = weak.update_in(cx, |s, w, cx| {
                                                if s.hub.tools.sheet.as_ref().is_some_and(|sh| {
                                                    !sh.busy && Rc::ptr_eq(&sh.token, &token)
                                                }) {
                                                    input.update(cx, |e, cx| {
                                                        e.set_value(path.to_string(), w, cx)
                                                    });
                                                }
                                            });
                                        }
                                    })
                                    .detach();
                                })
                                .disabled(sh.busy),
                            ),
                        )
                    } else {
                        body.child(input)
                    }
                }
                Control::Area(e) => body.child(Textarea::new(e).disabled(sh.busy)),
                Control::Options(opts, chosen, multi) => {
                    let mut group = row().flex_wrap();
                    for (j, (id, text)) in opts.iter().enumerate() {
                        let selected = chosen.contains(id);
                        let caption = if selected {
                            format!("✓ {text}")
                        } else {
                            text.clone()
                        };
                        let key = id.clone();
                        let multi = *multi;
                        group = group.child(
                            tab(format!("option-{i}-{j}"), caption, selected)
                                .when_some(sh.swatches.get(id), |b, colors| {
                                    b.child(
                                        div().flex().rounded_sm().overflow_hidden().children(
                                            colors
                                                .iter()
                                                .map(|c| div().size(px(12.)).bg(gpui::rgb(*c))),
                                        ),
                                    )
                                })
                                .disabled(sh.busy)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if let Some((_, Control::Options(_, v, _))) = s
                                        .hub
                                        .tools
                                        .sheet
                                        .as_mut()
                                        .and_then(|sh| sh.controls.get_mut(i))
                                    {
                                        if !multi {
                                            v.clear()
                                        }
                                        if v.contains(&key) {
                                            v.retain(|x| x != &key)
                                        } else {
                                            v.push(key.clone())
                                        }
                                        cx.notify()
                                    }
                                })),
                        )
                    }
                    body.child(group)
                }
            };
        }
        let mut footer = row().flex_none().justify_end().flex_wrap().child(
            link(
                "cancel-sheet",
                sh.cancel.as_ref().map_or("Close", |(label, _)| *label),
                cx,
                Self::dismiss_sheet,
            )
            .disabled(sh.busy),
        );
        for (i, (name, _)) in sh.actions.iter().enumerate().rev() {
            let destructive = hig::destructive(name);
            footer = footer.child(
                link(("submit-sheet", i), name.clone(), cx, move |s, w, cx| {
                    s.submit_sheet(i, w, cx)
                })
                .disabled(sh.busy)
                .when(destructive, |b| b.danger())
                .when(i == 0 && !destructive, |b| b.primary()),
            );
        }
        Some(
            stack()
                .size_full()
                .absolute()
                .inset_0()
                .occlude()
                .track_focus(sh.focus.as_ref()?)
                .bg(rgb(hig::SUNKEN).opacity(0.62))
                .text_size(px(13.))
                .text_color(rgb(TEXT))
                .p_4()
                .items_center()
                .justify_center()
                .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                    if e.keystroke.key == "escape"
                        && s.hub.tools.sheet.as_ref().is_some_and(|sh| !sh.busy)
                    {
                        s.dismiss_sheet(w, cx);
                        cx.stop_propagation()
                    }
                }))
                .child(
                    card()
                        .shadow_xl()
                        .w_full()
                        .max_w(px(if sh.image.is_some() || !sh.passages.is_empty() {
                            680.
                        } else if sh.controls.is_empty() && sh.detail.len() < 360 {
                            432.
                        } else {
                            560.
                        }))
                        .max_h(relative(1.))
                        .child(
                            stack()
                                .id("decision-body")
                                .overflow_y_scroll()
                                .child(body.flex_shrink_0()),
                        )
                        .when_some(sh.error.clone(), |v, e| {
                            v.child(muted(e).text_color(rgb(RED)))
                        })
                        .when(sh.busy, |v| v.child(muted("Working…")))
                        .child(footer),
                ),
        )
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests;
impl Sheet {
    pub(super) fn set_choice(&mut self, index: usize, id: String, name: String) {
        if let Some((_, Control::Options(opts, chosen, _))) = self.controls.get_mut(index) {
            opts.push((id.clone(), name));
            *chosen = vec![id]
        }
    }
}

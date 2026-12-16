//! Short, account-local decisions shared by the transcript, inspector and document editors.
//! The same sheet stays open on failure. A late response cannot close a newer sheet.
use super::*;
type Action = Rc<dyn Fn(&mut Workspace, &[String], &mut Window, &mut Cx) -> Result<(), String>>;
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
    error: Option<String>,
    pub(super) busy: bool,
    pub(super) token: Rc<()>,
    focus: Option<FocusHandle>,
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
        if let Some((_, Control::Line(input))) = sheet.controls.first() {
            input.update(cx, |e, cx| e.focus(w, cx));
        } else {
            w.focus(&focus, cx);
        }
        sheet.focus = Some(focus);
        self.hub.tools.sheet = Some(sheet);
        cx.notify()
    }
    pub(in crate::shell) fn close_sheet(&mut self, cx: &mut Cx) {
        self.hub.tools.sheet = None;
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
            .map(|(_, c)| match c {
                Control::Line(i) => i.read(cx).value().to_string(),
                Control::Area(i) => i.read(cx).value().to_string(),
                Control::Options(_, v, _) => v.join("\n"),
            })
            .collect();
        if let Err(e) = action(self, &values, w, cx) {
            self.sheet_error(e, cx)
        }
        cx.notify()
    }
    pub(in crate::shell) fn sheet_view(&self, cx: &Cx) -> Option<Div> {
        let sh = self.hub.tools.sheet.as_ref()?;
        let mut body = stack().gap_3().child(heading(sh.title.clone()));
        if !sh.detail.is_empty() {
            body = body.child(div().child(sh.detail.clone()))
        }
        for (i, (name, c)) in sh.controls.iter().enumerate() {
            body = body.child(label(name.clone()));
            body = match c {
                Control::Line(e) => {
                    body.child(Input::new(e).aria_label(name.clone()).disabled(sh.busy))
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
        let mut footer = row().flex_wrap().child(
            link("cancel-sheet", "Close", cx, |s, w, cx| {
                s.close_sheet(cx);
                w.focus(&s.focus, cx)
            })
            .disabled(sh.busy),
        );
        for (i, (name, _)) in sh.actions.iter().enumerate() {
            footer = footer.child(
                link(("submit-sheet", i), name.clone(), cx, move |s, w, cx| {
                    s.submit_sheet(i, w, cx)
                })
                .disabled(sh.busy)
                .when(i == 0, |b| b.primary()),
            );
        }
        Some(
            stack()
                .size_full()
                .absolute()
                .inset_0()
                .occlude()
                .track_focus(sh.focus.as_ref()?)
                .bg(rgba(0x08061199))
                .text_size(px(13.))
                .text_color(rgb(TEXT))
                .p_4()
                .items_center()
                .justify_center()
                .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                    if e.keystroke.key == "escape"
                        && s.hub.tools.sheet.as_ref().is_some_and(|sh| !sh.busy)
                    {
                        s.close_sheet(cx);
                        w.focus(&s.focus, cx);
                        cx.stop_propagation()
                    }
                }))
                .child(
                    card()
                        .shadow_xl()
                        .w_full()
                        .max_w(px(680.))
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
#[gpui::test]
fn checkpoint_rechecks_scope_and_fork_keeps_the_revision_choice(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let writes = Rc::new(std::cell::RefCell::new(Vec::new()));
    let original = json!({"checkpoint":{"kind":"git_tree","turn_index":2},"files":[{"path":"a.rs"},{"path":"b.rs"}],"patch":"original"});
    let mut changed = original.clone();
    changed["patch"] = json!("new edits");
    let mut view = None;
    let handle = cx.open_window(size(px(760.), px(760.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut s = Workspace::new(w, cx);
            let log = writes.clone();
            s.client = Some(crate::live::settings_fixture(
                cx,
                move |method, path, body| {
                    if method == Method::POST {
                        log.borrow_mut().push((path.to_owned(), body));
                    }
                    if path.ends_with("/preview") {
                        changed.clone()
                    } else {
                        json!({})
                    }
                },
            ));
            s
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    let select = |s: &mut Workspace, i: usize, item: &str| {
        let sh = s.hub.tools.sheet.as_mut().unwrap();
        let Control::Options(_, selected, _) = &mut sh.controls[i].1 else {
            panic!()
        };
        *selected = vec![item.into()];
    };
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.rollback_preview(s.nav.current(), "test".into(), original, w, cx);
            s.submit_sheet(0, w, cx);
            assert!(s.hub.tools.sheet.as_ref().unwrap().error.is_some());
            select(s, 0, "a.rs");
            s.submit_sheet(0, w, cx);
        })
    });
    ui.run_until_parked();
    assert!(writes.borrow().is_empty());
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let sh = s.hub.tools.sheet.as_ref().unwrap();
            assert!(sh.detail.contains("new edits"));
            assert!(matches!(&sh.controls[0].1,Control::Options(_,items,_) if items.is_empty()));
            select(s, 0, "b.rs");
            s.submit_sheet(0, w, cx);
            s.submit_sheet(0, w, cx);
        })
    });
    ui.run_until_parked();
    assert_eq!(
        *writes.borrow(),
        vec![(
            "/api/v1/checkpoints/test/rollback".into(),
            json!({"selected_files":["b.rs"]})
        )]
    );
    for include in [true, false] {
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.workflow_fixture("fork", w, cx);
                if !include {
                    select(s, 1, "Conversation only");
                }
                s.submit_sheet(0, w, cx)
            })
        });
        ui.run_until_parked();
        let log = writes.borrow();
        let (path, body) = log.last().unwrap();
        assert_eq!(path, "/api/v1/chats/demo/fork");
        assert_eq!(body["branch_repo"], include);
        assert_eq!(body["message_id"], "message");
    }
}

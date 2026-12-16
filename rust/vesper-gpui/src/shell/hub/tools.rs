//! Native engineering destinations. Keep server payloads in the account-scoped Hub.
//! Inputs live only in memory and are never serialized into Chat's draft store.
use super::*;
use crate::shell::style as hig;
use std::rc::Rc;
#[cfg(feature = "snapshots")]
mod checks;
mod flows;
pub(in crate::shell) mod pages;
mod reviews;
mod settings;
mod war;
type Keys = Vec<(&'static str, String)>;
impl Route {
    pub(super) fn tool(self) -> bool {
        matches!(
            self,
            Self::Page(_) | Self::Workflows | Self::Reviews | Self::War | Self::Settings
        )
    }
}
pub(super) struct Tools {
    pub(super) serial: u64,
    poll: u64,
    form: Option<Form>,
    pages: pages::State,
    flow: flows::Flow,
    pr: reviews::Review,
    room: war::Room,
    prefs: settings::Prefs,
}
impl Tools {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            serial: 0,
            poll: 0,
            form: None,
            pages: Default::default(),
            flow: Default::default(),
            pr: reviews::Review::new(w, cx),
            room: war::Room::new(w, cx),
            prefs: settings::Prefs::new(w, cx),
        }
    }
    pub(super) fn enter(&mut self, _: Route) {
        self.serial += 1;
        self.form = None;
    }
}
fn search(hint: &'static str, w: &mut Window, cx: &mut Cx) -> Entity<InputState> {
    let editor = input(hint, w, cx);
    cx.observe(&editor, |_, _, cx| cx.notify()).detach();
    editor
}
fn heading(name: impl Into<SharedString>) -> Div {
    label(name)
        .text_size(px(23.))
        .font_weight(FontWeight::BOLD)
        .flex_1()
}
fn chip(title: impl Into<SharedString>, color: u32) -> Div {
    muted(title)
        .text_color(rgb(color))
        .bg(rgb(color).opacity(0.12))
        .rounded(px(5.))
        .font_weight(FontWeight::MEDIUM)
        .px(px(6.))
        .py(px(2.))
        .flex_shrink_0()
}
const GOLD: u32 = hig::ORANGE;
const RED: u32 = hig::RED;
fn status(v: &str) -> Div {
    chip(
        v.replace('_', " "),
        match v {
            "failed" | "error" | "failure" | "rejected" => RED,
            "ready" | "done" | "passing" | "enabled" | "passed" | "success" | "succeeded"
            | "completed" | "open" => GREEN,
            "waiting" | "pending" | "draft" | "paused" => GOLD,
            _ => BLUE,
        },
    )
}
fn body(id: impl Into<ElementId>, d: Div) -> Div {
    stack().size_full().child(
        div()
            .id(id)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(d.gap_3().p_5().flex_shrink_0()),
    )
}
fn link(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    cx: &Cx,
    handler: impl Fn(&mut Workspace, &mut Window, &mut Cx) + 'static,
) -> Button {
    button(id, title).on_click(cx.listener(move |s, _, w, cx| {
        handler(s, w, cx);
        cx.notify()
    }))
}
fn tab(id: impl Into<ElementId>, title: impl Into<SharedString>, active: bool) -> Button {
    button(id, title).when(active, |b| {
        b.bg(rgb(hig::SELECTED))
            .text_color(rgb(hig::BLUE))
            .font_weight(FontWeight::SEMIBOLD)
    })
}
fn lines(v: &Value, k: &str) -> Vec<String> {
    array(v, k)
        .iter()
        .filter_map(|i| i.as_str().map(str::to_owned))
        .collect()
}
fn parts(s: &str) -> Vec<&str> {
    s.split([',', '\n'])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect()
}
struct Field(&'static str, String, usize);
fn item(name: &'static str, value: impl Into<String>) -> Field {
    Field(name, value.into(), 1)
}
fn area(name: &'static str, value: impl Into<String>) -> Field {
    Field(name, value.into(), 4)
}
enum Editor {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
}
type Values = HashMap<&'static str, String>;
type Submit = dyn Fn(&mut Workspace, &Values, &mut Window, &mut Cx) -> Result<(), String>;
struct Form {
    title: String,
    action: &'static str,
    fields: Vec<(&'static str, Editor)>,
    submit: Rc<Submit>,
    error: Option<String>,
}
fn number(t: &str, lo: i64, hi: i64) -> Result<i64, String> {
    t.parse()
        .ok()
        .filter(|x| (lo..=hi).contains(x))
        .ok_or_else(|| format!("Enter a number between {lo} and {hi}."))
}
fn required(t: &str) -> Result<&str, String> {
    if t.trim().is_empty() {
        Err("Complete the required fields.".into())
    } else {
        Ok(t.trim())
    }
}
impl Workspace {
    fn form(
        &mut self,
        title: impl Into<String>,
        action: &'static str,
        fields: Vec<Field>,
        w: &mut Window,
        cx: &mut Cx,
        submit: impl Fn(&mut Workspace, &Values, &mut Window, &mut Cx) -> Result<(), String> + 'static,
    ) {
        let fields = fields
            .into_iter()
            .map(|Field(label, value, rows)| {
                let editor = if rows > 1 {
                    Editor::Area(
                        cx.new(|cx| TextareaState::new(w, cx).rows(rows).default_value(value)),
                    )
                } else {
                    Editor::Line(cx.new(|cx| {
                        InputState::new(w, cx)
                            .masked(rows == 0)
                            .default_value(value)
                    }))
                };
                (label, editor)
            })
            .collect();
        self.hub.confirmation = None;
        self.hub.tools.form = Some(Form {
            title: title.into(),
            action,
            fields,
            submit: Rc::new(submit),
            error: None,
        });
        cx.notify()
    }
    fn submit_form(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.hub.busy {
            return;
        }
        let Some(mut f) = self.hub.tools.form.take() else {
            return;
        };
        let vals = f
            .fields
            .iter()
            .map(|(k, e)| {
                (
                    *k,
                    match e {
                        Editor::Line(i) => i.read(cx).value().to_string(),
                        Editor::Area(i) => i.read(cx).value().to_string(),
                    },
                )
            })
            .collect();
        if let Err(e) = (f.submit)(self, &vals, w, cx) {
            f.error = Some(e);
            self.hub.tools.form = Some(f)
        } else if self.hub.busy {
            self.hub.tools.form = Some(f)
        }
        cx.notify()
    }
    fn form_view(&self, f: &Form, cx: &Cx) -> Div {
        let actions = row()
            .child(heading(f.title.clone()))
            .child(
                link("close-form", "Cancel", cx, |s, _, _| {
                    s.hub.tools.form = None
                })
                .disabled(self.hub.busy),
            )
            .child(
                link("save-form", f.action, cx, Self::submit_form)
                    .primary()
                    .disabled(self.hub.busy),
            );
        let mut d = stack().gap_3().p_4().child(actions);
        if let Some(err) = &f.error {
            d = d.child(muted(err.clone()).text_color(rgb(RED)))
        }
        d.child(
            stack()
                .id("edit-fields")
                .overflow_y_scroll()
                .flex_1()
                .items_center()
                .child(
                    card()
                        .flex_shrink_0()
                        .w_full()
                        .max_w(px(760.))
                        .gap_3()
                        .children(f.fields.iter().map(|(name, e)| {
                            let field = stack().gap_1().child(label(*name));
                            match e {
                                Editor::Line(i) => field
                                    .child(Input::new(i).aria_label(*name).disabled(self.hub.busy)),
                                Editor::Area(i) => {
                                    field.child(Textarea::new(i).disabled(self.hub.busy))
                                }
                            }
                        })),
                ),
        )
    }
    pub(super) fn tool_keys(&self, r: Route) -> Keys {
        let t = &self.hub.tools;
        match r {
            Route::Page(p) => self.page_keys(p),
            Route::Workflows => t.flow.keys(),
            Route::War => t.room.keys(),
            Route::Reviews => t.pr.keys(),
            Route::Settings => t.prefs.keys(),
            _ => vec![],
        }
    }
    pub(super) fn refresh_tool(&mut self, r: Route, w: &mut Window, cx: &mut Cx) {
        for (k, path) in self.tool_keys(r) {
            self.fetch_hub(k, path, w, cx)
        }
    }
    fn choose_tool(&mut self, r: Route, w: &mut Window, cx: &mut Cx) {
        self.hub.pending.remove("Document version");
        self.hub.tools.enter(r);
        self.hub.confirmation = None;
        self.hub.notice = None;
        if self.route() == Some(r) {
            self.refresh_hub(w, cx)
        } else {
            self.show_route(r, w, cx)
        }
        cx.notify()
    }
    pub(super) fn tool_loaded(&mut self, key: &'static str, w: &mut Window, cx: &mut Cx) {
        self.settings_loaded(key, w, cx);
        if matches!(key, "Design" | "Canvas" | "Document version") {
            self.document_loaded(key, w, cx)
        }
        if key == "PR detail" {
            self.prepare_diff()
        }
        let active = match key {
            "Course" => matches!(
                field(&self.hub.data(key)["summary"], "state"),
                "authoring" | "scoping" | "researching" | "verifying"
            ),
            "Run" => flows::active(self.hub.data(key)),
            "Session" => war::active(&self.hub.data(key)["session"]),
            "Models" if self.route() == Some(Route::Settings) => self
                .hub
                .data(key)
                .as_array()
                .is_some_and(|groups| groups.iter().any(|g| g["checking"] == true)),
            _ => return,
        };
        self.hub.tools.poll += 1;
        let poll = self.hub.tools.poll;
        if !active {
            return;
        }
        let serial = self.hub.tools.serial;
        cx.spawn_in(w, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(3))
                .await;
            let _ = this.update_in(cx, |ws, w, cx| {
                if ws.hub.tools.serial == serial
                    && ws.hub.tools.poll == poll
                    && !ws.hub.pending.contains_key(key)
                    && let Some(r) = ws.route()
                    && let Some((_, path)) = ws.tool_keys(r).into_iter().find(|(k, _)| *k == key)
                {
                    ws.fetch_hub(key, path, w, cx)
                }
            });
        })
        .detach()
    }
    pub(super) fn tool_written(&mut self, path: &str, res: &Value, w: &mut Window, cx: &mut Cx) {
        self.hub.tools.form = None;
        self.hub.confirmation = None;
        self.hub.notice = Some("Saved".into());
        match self.route() {
            Some(Route::Workflows) => self.flow_written(path, res),
            Some(Route::Reviews) => self.pr_written(path, res),
            Some(Route::War) => self.war_written(path, res, w, cx),
            Some(Route::Page(p)) => self.page_written(p, path, res, w, cx),
            Some(Route::Settings) => self.setting_written(path, res, w, cx),
            _ => return,
        }
        self.refresh_hub(w, cx)
    }
    pub(super) fn tool_link(&mut self, path: &str, w: &mut Window, cx: &mut Cx) {
        let t = &mut self.hub.tools;
        let segments = path.trim_matches('/').split('/').collect::<Vec<_>>();
        if let [
            mode @ ("apps" | "present"),
            kind @ ("designs" | "slides"),
            id,
        ] = segments.as_slice()
            && valid(id)
        {
            self.open_page(
                if *kind == "slides" {
                    Destination::Slides
                } else {
                    Destination::Designs
                },
                id,
                w,
                cx,
            );
            self.hub.tools.pages.present = *mode == "present";
            return;
        }
        if let Some(p) = segments.first().and_then(|s| Destination::parse(s)) {
            let id = segments.get(1).copied().unwrap_or("");
            if !id.is_empty() && !valid(id) {
                self.hub.notice = Some("Invalid destination".into());
                cx.notify();
                return;
            }
            self.open_page(p, id, w, cx);
            return;
        }
        let r = match segments.as_slice() {
            ["workflows", "runs", id] | ["workflow-runs", id] if valid(id) => {
                t.flow = flows::Flow::default();
                t.flow.run = Some(id.to_string());
                Route::Workflows
            }
            ["workflows", id] if valid(id) => {
                t.flow.select(id);
                Route::Workflows
            }
            ["workflows"] => Route::Workflows,
            ["war-room", id] if valid(id) => {
                t.room.open(id);
                Route::War
            }
            ["war-room"] => Route::War,
            ["settings", page] => {
                t.prefs.select(page);
                Route::Settings
            }
            ["settings"] => Route::Settings,
            ["prs"] => {
                t.pr.open(String::new());
                Route::Reviews
            }
            ["prs", a, b, n] if reviews::target(a, b, n) => {
                t.pr.open(format!("{a}/{b}/{n}"));
                Route::Reviews
            }
            _ => {
                self.hub.notice = Some("Unknown destination".into());
                cx.notify();
                return;
            }
        };
        self.choose_tool(r, w, cx)
    }
    pub(super) fn tool_side(&self, r: Route, cx: &mut Cx) -> Div {
        let mut d = stack().gap_1();
        if let Route::Page(p) = r {
            return d.child(self.page_side(p, cx));
        }
        if r == Route::Settings {
            return d.child(self.settings_side(cx));
        }
        for dest in [Route::Workflows, Route::Reviews, Route::War] {
            d = d.child(
                side_item(dest.name(), dest.name(), dest == r)
                    .icon(Icon::new(dest.icon()))
                    .on_click(cx.listener(move |s, _, w, cx| s.show_route(dest, w, cx))),
            )
        }
        d.mt_1().child(match r {
            Route::Workflows => self.flow_side(cx),
            Route::Reviews => self.pr_side(cx),
            _ => self.war_side(cx),
        })
    }
    fn tool_actions(&self, r: Route, cx: &Cx) -> Div {
        let loading = self
            .tool_keys(r)
            .iter()
            .any(|(k, _)| self.hub.pending.contains_key(k) && !self.hub.data.contains_key(k));
        row().when(loading, |v| v.child(muted("Loading…"))).child(
            tool("Refresh", hig::icon(Glyph::RefreshCw, MUTED, 15.))
                .on_click(cx.listener(|s, _, w, cx| s.refresh_hub(w, cx))),
        )
    }
    pub(super) fn tool_screen(&self, r: Route, width: f32, cx: &mut Cx) -> Div {
        if let Some(f) = &self.hub.tools.form {
            return self.form_view(f, cx).flex_1();
        }
        stack()
            .flex_1()
            .when(!matches!(r, Route::Settings | Route::Page(_)), |v| {
                v.child(
                    row()
                        .px_5()
                        .h(px(46.))
                        .flex_none()
                        .text_size(px(13.))
                        .border_b_1()
                        .border_color(rgb(BORDER))
                        .child(hig::icon(r.icon(), BLUE, 16.))
                        .child(label(r.name()))
                        .child(div().flex_1())
                        .child(self.tool_actions(r, cx)),
                )
            })
            .child(match r {
                Route::Page(p) => self.page_screen(p, width, cx),
                Route::Workflows => self.flow_screen(width, cx),
                Route::Reviews => self.pr_screen(cx),
                Route::War => self.war_screen(width, cx),
                _ => self.settings_screen(width, cx),
            })
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(super) fn diff_scroll(&self) -> ScrollHandle {
        self.hub.tools.pr.scroll.0.borrow().base_handle.clone()
    }
    pub(in crate::shell) fn tool_fixture(&mut self, r: Route, count: usize, _: &mut Cx) {
        if let Route::Page(p) = r {
            self.page_fixture(p);
            return;
        }
        let t = &mut self.hub.tools;
        let data = &mut self.hub.data;
        if std::env::var_os("VESPER_GPUI_EMPTY").is_some() {
            return;
        }
        match r {
            Route::Settings => {
                t.prefs.select(
                    &std::env::var("VESPER_GPUI_PANE").unwrap_or_else(|_| "appearance".into()),
                );
                settings::settings_fixture(data);
                data.insert("Personas",json!({"personas":[{"id":"a","name":"Judy","is_default":true,"capabilities":{"code":true,"images":true},"custom_instructions":"Review code, explain decisions and check the results.","tone":"friendly","default_harness":"codex","default_model":"gpt-6","default_effort":"high","in_chat_list":true,"suggest_followups":true},{"id":"b","name":"Iris","tone":"concise","capabilities":{"images":true}}]}));
            }
            Route::Workflows => {
                let key = "demo";
                t.flow.select(key);
                t.flow.node = "review".into();
                data.insert("Automation",json!({"workflows":[{"name":"Release readiness","description":"Check changes, review the findings and share a summary.","id":key,"published_version":4,"unpublished_changes":true,"issues":[],"draft":{"nodes":[{"id":"start","title":"New request","type":"trigger","config":{}},{"id":"review","title":"Review changes","type":"agent","config":{"prompt":"Review the diff and summarize risk."}},{"id":"gate","title":"Human review","type":"gate","config":{"prompt":"Ready for release?"}},{"id":"post","type":"chat","title":"Post summary","config":{}}],"edges":[{"from":"start","to":"review"},{"from":"review","to":"gate"},{"from":"gate","to":"post"}]}}]}));
            }
            Route::War => {
                t.room.open("session");
                let entry = json!({"id":"session","title":"When should we ship the new desktop?","prompt":"Compare staged dogfooding with an immediate rollout.","status":"ready","synthesis":{"recommended_bet":"Start with an opt-in release","recommended_confidence_pct":84,"summary_markdown":"Keep the current client available through the trial.","consensus_points":["Verify recovery on a second machine.","Keep both apps independently launchable."]}});
                data.insert("Sessions", json!({"sessions":[entry]}));
                data.insert("Session",json!({"session":entry,"blind_entries":[{"persona_name":"Judy","stance":"support","confidence_pct":86,"summary":"Stage the release.","body_markdown":"Exercise the migration with production-sized transcripts first."}]}));
            }
            Route::Reviews => {
                t.pr.open("studio/project/42".into());
                let patch = (0..count.max(20))
                    .map(|i| {
                        format!(
                            "@@ -{0},3 +{0},3 @@ fn refresh()\n     let draft = editor.value();\n-    session.reset();\n+    session.restore(draft);\n     redraw();\n",
                            1 + i * 6
                        )
                    })
                    .collect::<String>();
                data.insert("PR detail",json!({"pr":{"title":"Keep drafts when reconnecting to a session","owner":"studio","repo":"project","number":42,"head_sha":"1234","repository":"studio/project","head_ref":"fix/restore","base_ref":"main","changed_files":1,"state":"open","additions":20,"deletions":20,"ci":{"state":"passing"},"files":[{"filename":"src/session.rs","patch":patch}]},"guide":{"files":[{"path":"src/session.rs","level":"high","patch_hash":"abc"}]}}));
                self.prepare_diff()
            }
            _ => {}
        }
    }
}

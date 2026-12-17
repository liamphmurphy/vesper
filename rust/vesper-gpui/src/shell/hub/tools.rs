//! Native engineering destinations. Keep server payloads in the account-scoped Hub.
//! Inputs live only in memory and are never serialized into Chat's draft store.
use super::*;
use crate::shell::style as hig;
use std::rc::Rc;
mod checkpoints;
#[cfg(feature = "snapshots")]
mod checks;
mod conversations;
mod fields;
mod message;
mod sharing;
mod sheets;
mod vault;
pub(in crate::shell) use sheets::Sheet;
mod flows;
pub(in crate::shell) mod pages;
mod reviews;
mod settings;
pub(in crate::shell) use settings::model_picker;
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
pub(in crate::shell) struct Tools {
    pub(super) serial: u64,
    poll: u64,
    sheet: Option<Sheet>,
    form: Option<Form>,
    submitting: Option<Rc<Submit>>,
    drafts: HashMap<String, Form>,
    pub(in crate::shell) pages: pages::State,
    flow: flows::Flow,
    pr: reviews::Review,
    room: war::Room,
    prefs: settings::Prefs,
}
impl Tools {
    pub(super) fn submitting(&self) -> Option<Rc<Submit>> {
        self.submitting.clone()
    }
    pub(super) fn finish_draft_send(&mut self, submit: &Rc<Submit>, result: Result<Value, &str>) {
        let Some(form) = self
            .form
            .iter_mut()
            .chain(self.drafts.values_mut())
            .find(|f| Rc::ptr_eq(&f.submit, submit))
        else {
            return;
        };
        match result {
            Ok(response) => {
                form.execution = Some(response);
                form.error = None;
            }
            Err(e) => {
                form.execution = None;
                form.error = Some(format!("Send failed · {e}. Your edits are still here."));
            }
        }
    }
    pub(super) fn settle_background_form(&mut self, submit: &Rc<Submit>, succeeded: bool) {
        let keep = |form: &mut Form| {
            if !Rc::ptr_eq(&form.submit, submit) {
                return true;
            }
            if !succeeded {
                form.error = Some("Save failed. Your edits are still here.".into());
            }
            !succeeded
        };
        self.drafts.retain(|_, form| keep(form));
        if self.form.as_mut().is_some_and(|form| !keep(form)) {
            self.form = None;
        }
    }

    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            serial: 0,
            poll: 0,
            sheet: None,
            form: None,
            submitting: None,
            drafts: HashMap::new(),
            pages: Default::default(),
            flow: Default::default(),
            pr: reviews::Review::new(w, cx),
            room: war::Room::new(w, cx),
            prefs: settings::Prefs::new(w, cx),
        }
    }
    pub(super) fn enter(&mut self, _: Route) {
        self.serial += 1;
        if let Some(f) = self.form.take()
            && let Some(key) = f.key.clone()
        {
            self.drafts.insert(key, f);
        }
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
struct Pair {
    source: Value,
    key: Entity<InputState>,
    value: Entity<InputState>,
    enabled: bool,
}
impl Pair {
    fn new(v: Value, w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            key: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("Key")
                    .default_value(string(&v, "key"))
            }),
            value: cx.new(|cx| {
                InputState::new(w, cx)
                    .masked(
                        v["secret_handle"].is_string()
                            || matches!(
                                field(&v, "key").to_ascii_lowercase().as_str(),
                                "authorization"
                                    | "proxy-authorization"
                                    | "cookie"
                                    | "set-cookie"
                                    | "x-api-key"
                            ),
                    )
                    .placeholder("Value")
                    .default_value(string(&v, "value"))
            }),
            enabled: v["enabled"].as_bool().unwrap_or(true),
            source: v,
        }
    }
    fn read(&self, cx: &Cx) -> Value {
        let mut v = self.source.clone();
        v["key"] = json!(self.key.read(cx).value().to_string());
        v["value"] = json!(self.value.read(cx).value().to_string());
        v["enabled"] = json!(self.enabled);
        v
    }
}
enum Editor {
    Pairs(Vec<Pair>),
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
}
type Values = HashMap<&'static str, String>;
pub(super) type Submit =
    dyn Fn(&mut Workspace, &Values, &mut Window, &mut Cx) -> Result<(), String>;
type FieldValidator = fn(&str, &str) -> Option<&'static str>;
struct Form {
    execution: Option<Value>,
    answers: Vec<String>,
    advanced: bool,
    key: Option<String>,
    title: String,
    action: &'static str,
    fields: Vec<(&'static str, Editor)>,
    submit: Rc<Submit>,
    validate: Option<FieldValidator>,
    invalid: Option<&'static str>,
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
    fn draft_key(&self, r: Route) -> Option<String> {
        match r {
            Route::Page(p) => Some(format!("{p:?}/{:?}/{:?}", self.selected(p), self.sub(p))),
            Route::Workflows => Some(format!(
                "workflow/{:?}/{:?}",
                self.hub.tools.flow.workflow, self.hub.tools.flow.run
            )),
            Route::Reviews => Some(format!("review/{}", self.hub.tools.pr.target)),
            Route::War => Some(format!("war/{}", self.hub.tools.room.session)),
            _ => None,
        }
    }
    fn form(
        &mut self,
        title: impl Into<String>,
        action: &'static str,
        fields: Vec<Field>,
        w: &mut Window,
        cx: &mut Cx,
        submit: impl Fn(&mut Workspace, &Values, &mut Window, &mut Cx) -> Result<(), String> + 'static,
    ) {
        let key = if fields
            .iter()
            .any(|f| f.2 == 0 && f.0 != "Credential · blank keeps existing")
        {
            None
        } else {
            self.route().and_then(|r| self.draft_key(r))
        };
        let fields = fields
            .into_iter()
            .map(|Field(label, value, rows)| {
                let editor = if matches!(label, "Headers" | "Parameters" | "Form data")
                    && rows > 1
                    && let Ok(entries) = serde_json::from_str::<Vec<Value>>(&value)
                    && entries.iter().all(Value::is_object)
                {
                    Editor::Pairs(entries.into_iter().map(|v| Pair::new(v, w, cx)).collect())
                } else if rows > 1 {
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
                if matches!(
                    label,
                    "Time zone"
                        | "Frequency"
                        | "Time · HH:MM"
                        | "Month day"
                        | "Weekdays"
                        | "Cron expression"
                        | "URL"
                        | "Authentication"
                        | "Branch route"
                        | "Harness override"
                        | "Task kind"
                        | "App slug"
                ) && let Editor::Line(ref i) = editor
                {
                    cx.observe(i, |_, _, cx| cx.notify()).detach();
                }
                (label, editor)
            })
            .collect();
        self.hub.confirmation = None;
        self.hub.tools.form = Some(Form {
            execution: None,
            answers: Vec::new(),
            advanced: false,
            key,
            title: title.into(),
            action,
            fields,
            submit: Rc::new(submit),
            validate: None,
            invalid: None,
            error: None,
        });
        cx.notify()
    }
    fn submit_form(&mut self, w: &mut Window, cx: &mut Cx) {
        self.submit_as(false, w, cx)
    }
    fn submit_as(&mut self, send: bool, w: &mut Window, cx: &mut Cx) {
        if self.hub.busy {
            return;
        }
        let Some(mut f) = self.hub.tools.form.take() else {
            return;
        };
        let mut vals: Values = f
            .fields
            .iter()
            .map(|(k, e)| {
                (
                    *k,
                    match e {
                        Editor::Pairs(items) => {
                            json!(items.iter().map(|p| p.read(cx)).collect::<Vec<_>>()).to_string()
                        }
                        Editor::Line(i) => i.read(cx).value().to_string(),
                        Editor::Area(i) => i.read(cx).value().to_string(),
                    },
                )
            })
            .collect();
        if let Some(validate) = f.validate {
            f.invalid = None;
            f.error = None;
            for &(name, ref editor) in &f.fields {
                if validate(name, &vals[name]).is_some() {
                    f.invalid = Some(name);
                    if let Editor::Line(input) = editor {
                        input.update(cx, |s, cx| s.focus(w, cx));
                    }
                    self.hub.tools.form = Some(f);
                    cx.notify();
                    return;
                }
            }
        }
        if send {
            vals.insert("Send draft", String::new());
        }
        self.hub.tools.submitting = Some(f.submit.clone());
        let result = (f.submit)(self, &vals, w, cx);
        self.hub.tools.submitting = None;
        if let Err(e) = result {
            f.error = Some(e);
            self.hub.tools.form = Some(f)
        } else if self.hub.busy || self.client.is_none() {
            if self.client.is_none() {
                f.error = Some("Connect to Vesper to save.".into())
            }
            self.hub.tools.form = Some(f)
        }
        cx.notify()
    }
    fn form_view(&self, f: &Form, cx: &Cx) -> Div {
        let actions = row()
            .flex_wrap()
            .child(heading(f.title.clone()))
            .when(
                f.title == "Saved request" || f.title == "New request",
                |v| {
                    v.child(
                        link("format-body", "Format JSON", cx, |s, w, cx| {
                            if let Some(f) = &mut s.hub.tools.form
                                && let Some((_, Editor::Area(i))) =
                                    f.fields.iter().find(|(name, _)| *name == "Body")
                            {
                                match serde_json::from_str::<Value>(&i.read(cx).value()) {
                                    Ok(value) => {
                                        i.update(cx, |e, cx| {
                                            e.set_value(format!("{value:#}"), w, cx)
                                        });
                                        f.error = None
                                    }
                                    Err(_) => {
                                        f.error = Some("Body must be valid JSON to format.".into())
                                    }
                                }
                            }
                        })
                        .disabled(self.hub.busy),
                    )
                },
            )
            .when(f.title == "Saved request", |v| {
                v.child(
                    link("send-draft", "Send without saving", cx, |s, w, cx| {
                        s.submit_as(true, w, cx)
                    })
                    .disabled(self.hub.busy),
                )
            })
            .child(
                link(
                    "close-form",
                    if f.title == "Saved request" {
                        "Discard edits"
                    } else {
                        "Cancel"
                    },
                    cx,
                    |s, _, _| s.hub.tools.form = None,
                )
                .disabled(self.hub.busy),
            )
            .child(
                link("save-form", f.action, cx, Self::submit_form)
                    .primary()
                    .disabled(self.hub.busy),
            );
        let mut d = stack().gap_3().p_4().child(actions);
        if f.title == "Saved request" {
            d = d.child(label(self.http_draft_target(&f.line("URL", cx))));
            if let Some(v) = &f.execution {
                let sent = if field(v, "error").is_empty() {
                    "Sent · draft unsaved"
                } else {
                    "Send failed · draft unsaved"
                };
                d = d.child(
                    stack()
                        .id("draft-response")
                        .max_h(px(220.))
                        .overflow_y_scroll()
                        .child(label(sent))
                        .child(self.draft_execution(v, cx).flex_shrink_0()),
                );
            }
        }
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
                        .children(f.fields.iter().enumerate().map(|(idx, (name, e))| {
                            if *name == "Tool arguments" && f.line("Task kind", cx) != "custom_app"
                                || *name == "Instructions"
                                    && f.line("Task kind", cx) == "custom_app"
                            {
                                return div();
                            }
                            if *name == "Known lesson keys" && !f.advanced {
                                return div();
                            }
                            let mut field = stack().gap_1().child(label(*name));
                            if f.invalid == Some(*name)
                                && let Some(validate) = f.validate
                                && let Some(error) = validate(name, &f.line(name, cx))
                            {
                                field = field.child(muted(error).text_color(rgb(RED)));
                            }
                            match e {
                                Editor::Pairs(entries) => {
                                    let mut field = field;
                                    for (j, p) in entries.iter().enumerate() {
                                        field = field.child(
                                            row()
                                                .child(
                                                    link(
                                                        format!("enabled-{idx}-{j}"),
                                                        if p.enabled { "On" } else { "Off" },
                                                        cx,
                                                        move |s, _, _| {
                                                            if let Some(Editor::Pairs(items)) = s
                                                                .hub
                                                                .tools
                                                                .form
                                                                .as_mut()
                                                                .and_then(|f| f.fields.get_mut(idx))
                                                                .map(|p| &mut p.1)
                                                                && let Some(p) = items.get_mut(j)
                                                            {
                                                                p.enabled = !p.enabled
                                                            }
                                                        },
                                                    )
                                                    .disabled(self.hub.busy),
                                                )
                                                .child(
                                                    Input::new(&p.key)
                                                        .aria_label("Key")
                                                        .disabled(self.hub.busy),
                                                )
                                                .child(
                                                    Input::new(&p.value)
                                                        .aria_label("Value")
                                                        .disabled(self.hub.busy),
                                                )
                                                .child(
                                                    link(
                                                        format!("remove-{idx}-{j}"),
                                                        "Remove",
                                                        cx,
                                                        move |s, _, _| {
                                                            if let Some(Editor::Pairs(items)) = s
                                                                .hub
                                                                .tools
                                                                .form
                                                                .as_mut()
                                                                .and_then(|f| f.fields.get_mut(idx))
                                                                .map(|p| &mut p.1)
                                                                && j < items.len()
                                                            {
                                                                items.remove(j);
                                                            }
                                                        },
                                                    )
                                                    .disabled(self.hub.busy),
                                                ),
                                        );
                                    }
                                    field.child(
                                        link(("add-row", idx), "+ Add row", cx, move |s, w, cx| {
                                            if let Some(Editor::Pairs(items)) = s
                                                .hub
                                                .tools
                                                .form
                                                .as_mut()
                                                .and_then(|f| f.fields.get_mut(idx))
                                                .map(|p| &mut p.1)
                                            {
                                                items.push(Pair::new(json!({}), w, cx))
                                            }
                                        })
                                        .disabled(self.hub.busy),
                                    )
                                }
                                Editor::Line(i) => self.choice_field(f, idx, field, name, i, cx),
                                Editor::Area(i) => {
                                    let mut field = field;
                                    if *name == "Selected line" && f.action == "Save comment" {
                                        return field.child(
                                            card().child(
                                                div()
                                                    .child(i.read(cx).value().to_string())
                                                    .font_family("Menlo"),
                                            ),
                                        );
                                    }
                                    if matches!(*name, "Units and lessons" | "Cases · JSON") {
                                        if *name == "Units and lessons" {
                                            field = field.child(self.outline_rows(i, f, cx));
                                        } else if let Ok(cases) =
                                            serde_json::from_str::<Vec<Value>>(&i.read(cx).value())
                                        {
                                            field = stack()
                                                .gap_1()
                                                .child(label("Existing cases"))
                                                .children(
                                                    cases.iter().map(|v| muted(string(v, "name"))),
                                                );
                                        }
                                        field = field.child(link(
                                            "raw-editor",
                                            if f.advanced {
                                                "Hide advanced fields"
                                            } else {
                                                "Advanced fields…"
                                            },
                                            cx,
                                            |s, _, _| {
                                                if let Some(f) = s.hub.tools.form.as_mut() {
                                                    f.advanced = !f.advanced
                                                }
                                            },
                                        ));
                                        if !f.advanced {
                                            return field;
                                        }
                                    }
                                    if *name == "Choose one" {
                                        for (ix, opt) in f.answers.iter().enumerate() {
                                            let editor = i.clone();
                                            let opt = opt.clone();
                                            field = field.child(
                                                tab(
                                                    ("option", ix),
                                                    opt.clone(),
                                                    i.read(cx).value().as_ref() == opt.as_str(),
                                                )
                                                .disabled(self.hub.busy)
                                                .on_click(cx.listener(move |_, _, w, cx| {
                                                    editor.update(cx, |s, cx| {
                                                        s.set_value(opt.clone(), w, cx)
                                                    });
                                                    cx.notify()
                                                })),
                                            );
                                        }
                                        return field;
                                    }
                                    if *name == "Arrange in order" {
                                        let values = serde_json::from_str::<Vec<String>>(
                                            &i.read(cx).value(),
                                        )
                                        .unwrap_or_default();
                                        for (ix, opt) in values.iter().enumerate() {
                                            let mut line = row().child(
                                                label(format!("{}. {opt}", ix + 1)).flex_1(),
                                            );
                                            for (delta, caption) in
                                                [(-1isize, "Move up"), (1, "Move down")]
                                            {
                                                let editor = i.clone();
                                                let dest = ix
                                                    .checked_add_signed(delta)
                                                    .filter(|j| *j < values.len());
                                                line =
                                                    line.child(
                                                        link(
                                                            format!("order-{ix}-{delta}"),
                                                            caption,
                                                            cx,
                                                            move |_, w, cx| {
                                                                if let Some(j) = dest
                                                                    && let Ok(mut v) =
                                                                        serde_json::from_str::<
                                                                            Vec<String>,
                                                                        >(
                                                                            &editor
                                                                                .read(cx)
                                                                                .value(),
                                                                        )
                                                                    && ix < v.len()
                                                                    && j < v.len()
                                                                {
                                                                    v.swap(ix, j);
                                                                    editor.update(cx, |s, cx| {
                                                                        s.set_value(
                                                                            json!(v).to_string(),
                                                                            w,
                                                                            cx,
                                                                        )
                                                                    });
                                                                }
                                                            },
                                                        )
                                                        .disabled(dest.is_none() || self.hub.busy)
                                                        .accessibility_label(format!(
                                                            "{caption} {opt}"
                                                        )),
                                                    );
                                            }
                                            field = field.child(line);
                                        }
                                        return field;
                                    }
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
        if let Route::Page(p @ (Destination::Artifacts | Destination::Canvases)) = r {
            self.hub.tools.pages.filters.entry(p).or_insert_with(|| {
                search(
                    if p == Destination::Artifacts {
                        "Filter by title, summary, type or ID…"
                    } else {
                        "Filter by title, kind or chat…"
                    },
                    w,
                    cx,
                )
            });
        }
        for (k, path) in self.tool_keys(r) {
            self.fetch_hub(k, path, w, cx)
        }
    }
    pub(super) fn resume_tool_draft(&mut self, r: Route) {
        if let Some(key) = self.draft_key(r) {
            self.hub.tools.form = self.hub.tools.drafts.remove(&key);
        }
    }
    fn choose_tool(&mut self, r: Route, w: &mut Window, cx: &mut Cx) {
        self.hub.pending.remove("Document version");
        self.hub.tools.enter(r);
        self.resume_tool_draft(r);
        self.hub.confirmation = None;
        self.hub.notice = None;
        if !self.wants_tab(w, cx)
            && let Some(id) = self.tool_target(r)
        {
            self.remember_target(r, id);
        }
        if self.route() == Some(r) && !self.wants_tab(w, cx) {
            self.refresh_hub(w, cx)
        } else {
            self.show_route(r, w, cx)
        }
        cx.notify()
    }
    pub(super) fn tool_loaded(&mut self, key: &'static str, w: &mut Window, cx: &mut Cx) {
        self.settings_loaded(key, w, cx);
        if key == "Workbook" {
            self.ensure_spreadsheet_editor(w, cx);
            if self.doc_inspector_open && self.document_dock_host().is_some() {
                let brief = self.hub.tools.pages.pending_brief.take();
                self.sync_document_dock_chat(brief, w, cx);
            }
        }
        if matches!(key, "Design" | "Canvas" | "Document version") {
            self.document_loaded(key, w, cx);
            if self.doc_inspector_open && self.document_dock_host().is_some() {
                let brief = self.hub.tools.pages.pending_brief.take();
                self.sync_document_dock_chat(brief, w, cx);
            }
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
        self.hub.notice = Some(
            if path.starts_with("http/requests/") && path.ends_with("/run") {
                if field(res, "error").is_empty() {
                    "Sent"
                } else {
                    "Send failed"
                }
            } else {
                "Saved"
            }
            .into(),
        );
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
            .min_h_0()
            .min_w_0()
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
                data.insert("Automation",json!({"workflows":[{"name":"Release readiness","description":"Check changes, review the findings and share a summary.","id":key,"updated_at":"2026-12-16T17:30:00Z","published_version":4,"unpublished_changes":true,"issues":[],"draft":{"nodes":[{"id":"start","title":"New request","type":"trigger","config":{}},{"id":"review","title":"Review changes","type":"agent","config":{"prompt":"Review the diff and summarize risk."}},{"id":"gate","title":"Human review","type":"gate","config":{"prompt":"Ready for release?"}},{"id":"post","type":"chat","title":"Post summary","config":{}}],"edges":[{"from":"start","to":"review"},{"from":"review","to":"gate"},{"from":"gate","to":"post"}]}}]}));
                if std::env::var_os("VESPER_GPUI_DETAIL").is_some() {
                    let g = &mut data.get_mut("Automation").unwrap()["workflows"][0]["draft"];
                    g["nodes"][1] = json!({"id":"review","title":"Review changes","type":"branch","config":{"condition_op":"contains","condition_value":"ready"}});
                    g["edges"] = json!([{"from":"start","to":"review"},{"from":"review","to":"gate","condition":"true"},{"from":"gate","to":"post"},{"from":"review","to":"post","condition":"false"}]);
                }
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
                if std::env::var_os("VESPER_GPUI_DETAIL").is_some() {
                    let pr = data.get_mut("PR detail").unwrap();
                    let path = "src/desktop/navigation/companion/session.rs";
                    pr["pr"]["files"][0]["filename"] = json!(path);
                    pr["guide"]["files"][0]["path"] = json!(path);
                    pr["pr"]["changed_files"] = json!(2);
                    pr["pr"]["files"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"filename":"src/mobile/session.rs","patch":patch}));
                    pr["guide"]["files"].as_array_mut().unwrap().push(
                        json!({"path":"src/mobile/session.rs","level":"low","patch_hash":"def"}),
                    );
                }
                self.prepare_diff()
            }
            _ => {}
        }
    }
}

impl Workspace {
    fn tool_target(&self, r: Route) -> Option<String> {
        match r {
            Route::Page(p) => Some(self.selected(p).into()),
            Route::Workflows => self.hub.tools.flow.workflow.clone(),
            _ => None,
        }
    }
    pub(in crate::shell) fn remember_target(&mut self, r: Route, id: String) {
        self.desktop
            .targets
            .retain(|slot, _| self.nav.keeps_note(*slot));
        let map = self
            .desktop
            .targets
            .entry(self.nav.note_slot(self.nav.active()))
            .or_default();
        map.retain(|(route, _)| *route != r);
        map.push((r, id));
    }
    pub(in crate::shell) fn focus_target(&mut self, r: Route) {
        let slot = self.nav.note_slot(self.nav.active());
        if let Some((_, id)) = self
            .desktop
            .targets
            .get(&slot)
            .and_then(|m| m.iter().find(|(k, _)| *k == r))
            .cloned()
        {
            match r {
                Route::Page(p) if self.selected(p) != id => self.set_page_id(p, &id),
                Route::Workflows if self.hub.tools.flow.workflow.as_ref() != Some(&id) => {
                    self.hub.tools.flow.select(&id)
                }
                _ => {}
            }
        } else if let Some(id) = self.tool_target(r) {
            self.remember_target(r, id);
        }
    }
}

use super::*;
use vesper_client_knowledge::core::types::normalize_folder_path;

#[derive(Clone)]
pub(super) enum Target {
    Page(Box<Note>),
    Folder(String),
}

impl Target {
    pub(super) fn path(&self) -> &str {
        match self {
            Self::Folder(path) => path,
            Self::Page(page) if page.path.is_empty() => &page.title,
            Self::Page(page) => &page.path,
        }
    }

    fn includes(&self, note: &Knowledge) -> bool {
        match self {
            Self::Page(p) => note.id.as_ref() == Some(&p.id),
            Self::Folder(path) => note.page["path"]
                .as_str()
                .is_some_and(|p| p.starts_with(&format!("{path}/"))),
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Page(p) => p.title.clone(),
            Self::Folder(f) => kn::name_of(f),
        }
    }
}

#[derive(Clone)]
pub(super) enum Action {
    New(String),
    Folder(String),
    Rename(Target),
    Move(Target, String),
    Delete(Target),
    Capture,
    Today,
    Switch,
    Preview(String),
}

impl Action {
    fn title(&self) -> &'static str {
        match self {
            Self::New(_) => "New document",
            Self::Folder(_) => "New folder",
            Self::Rename(_) => "Rename",
            Self::Move(..) => "Move to folder",
            Self::Delete(_) => "Delete permanently?",
            Self::Capture => "Quick capture",
            Self::Today => "Today’s note",
            Self::Switch => "Quick switcher",
            Self::Preview(_) => "Attachment",
        }
    }
    fn target(&self) -> Option<&Target> {
        match self {
            Self::Rename(t) | Self::Move(t, _) | Self::Delete(t) => Some(t),
            _ => None,
        }
    }
}

pub(super) fn page_path(id: &str) -> Result<String, String> {
    if !valid(id) {
        return Err("Invalid page ID".into());
    }
    Ok(format!("{API}/pages/{id}"))
}

pub(super) fn require_clean(dirty: bool, saving: bool) -> Result<(), String> {
    if dirty || saving {
        Err("Save your changes before continuing.".into())
    } else {
        Ok(())
    }
}

fn revision(page: &Note) -> Result<&str, String> {
    page.version_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Refresh before changing this page.".into())
}

pub(super) fn edit_body(page: &Note, title: Option<&str>, path: &str) -> Result<Value, String> {
    // Omit body_md and properties. The server preserves them under its row lock.
    let mut body = json!({"path":path, "base_version_id":revision(page)?});
    if let Some(title) = title {
        body["title"] = json!(title);
    }
    Ok(body)
}

pub(super) fn same_revision(page: &Note, detail: &Value) -> bool {
    detail["id"].as_str() == Some(&page.id)
        && revision(page).is_ok_and(|v| detail["version_id"].as_str() == Some(v))
        && detail["path"].as_str().unwrap_or_default() == page.path
        && detail["title"].as_str() == Some(&page.title)
}

pub(super) fn destination(target: &Target, folder: &str) -> Result<String, String> {
    let folder = normalize_folder_path(folder);
    let path = target.path();
    if folder == kn::parent_of(path) {
        return Err("Choose another folder.".into());
    }
    if matches!(target, Target::Folder(_))
        && (folder == path || folder.starts_with(&format!("{path}/")))
    {
        return Err("A folder can’t move inside itself.".into());
    }
    Ok(kn::join_path(&folder, &kn::name_of(path)))
}

impl Workspace {
    pub(super) fn explorer_dismiss(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tree = &mut self.knowledge.tree;
        if tree.busy {
            return;
        }
        tree.dialog = None;
        tree.problem = None;
        tree.picker.clear();
        if std::mem::take(&mut tree.restore_panel) {
            self.knowledge.panel = true;
            self.knowledge.editor.update(cx, |s, cx| s.focus(w, cx));
        } else {
            w.focus(&tree.focus, cx);
        }
        cx.notify();
    }

    pub(super) fn explorer_prompt(
        &mut self,
        action: Action,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tree = &mut self.knowledge.tree;
        if tree.busy {
            return;
        }
        tree.problem = None;
        tree.dialog = Some(action.clone());
        match action {
            Action::Capture => tree.capture.update(cx, |s, cx| s.focus(w, cx)),
            Action::Delete(_) | Action::Preview(_) | Action::Today => w.focus(&tree.focus, cx),
            _ => {
                let (value, placeholder) = match &action {
                    Action::Rename(t) => (t.name(), "New name"),
                    Action::New(_) => ("Untitled".into(), "Document title"),
                    Action::Folder(_) => (String::new(), "Folder name"),
                    Action::Move(_, to) => (to.clone(), "Folder path or leave blank for top level"),
                    _ => (String::new(), "Jump to doc, #heading or !attachment…"),
                };
                tree.field.update(cx, |s, cx| {
                    s.set_value(value, w, cx);
                    s.set_placeholder(placeholder, w, cx);
                    s.focus(w, cx);
                    s.select_all(w, cx);
                });
            }
        }
        if matches!(action, Action::Today) {
            self.explorer_submit(w, cx);
        }
        cx.notify();
    }

    fn check_explorer_target(&self, target: &Target) -> Result<(), String> {
        let note = &self.knowledge;
        if matches!(target, Target::Folder(_))
            && matches!(note.tree.dialog, Some(Action::Delete(_)))
        {
            require_clean(note.dirty, note.saving)?;
        }
        if target.includes(note) {
            require_clean(note.dirty, note.saving)?;
            if let Target::Page(page) = target
                && !same_revision(page, &note.page)
            {
                return Err("This page changed. Reload it before continuing.".into());
            }
        }
        Ok(())
    }

    fn explorer_submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.knowledge.tree.busy {
            return;
        }
        if let Err(error) = self.try_explorer_submit(w, cx) {
            self.knowledge.tree.problem = Some(error);
        }
        cx.notify();
    }

    fn try_explorer_submit(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let tree = &self.knowledge.tree;
        let Some(action) = tree.dialog.clone() else {
            return Ok(());
        };
        let value = tree.field.read(cx).value();
        let text = value.trim();
        if let Some(target) = action.target() {
            self.check_explorer_target(target)?;
        }
        if matches!(
            action,
            Action::New(_) | Action::Folder(_) | Action::Rename(_)
        ) && let Some(error) = kn::name_error(text)
        {
            return Err(error);
        }
        let agent = tree.agent;
        let (method, path, body) = match &action {
            Action::New(folder) | Action::Folder(folder) => {
                let (name, folder) = if matches!(action, Action::Folder(_)) {
                    ("Untitled", kn::join_path(folder, text))
                } else {
                    (text, folder.clone())
                };
                self.explorer_create(name.to_string(), folder, w, cx);
                return Ok(());
            }
            Action::Today => (
                Method::POST,
                format!("{API}/daily"),
                json!({"date":jiff::Zoned::now().date().to_string()}),
            ),
            Action::Capture => {
                let input = kn::capture_input(&tree.capture.read(cx).value())
                    .ok_or("Write something to capture.")?;
                (Method::POST, format!("{API}/capture"), json!(input))
            }
            Action::Rename(t) | Action::Move(t, _) => {
                let rename = matches!(action, Action::Rename(_));
                let to = if !rename {
                    destination(t, text)?
                } else {
                    match t {
                        Target::Page(p) => {
                            kn::plan_page_rename(p, text)
                                .ok_or("Choose another name.")?
                                .path
                        }
                        Target::Folder(from) => {
                            kn::plan_folder_rename(from, text, &[])
                                .ok_or("Choose another name.")?
                                .to
                        }
                    }
                };
                match t {
                    Target::Page(p) => (
                        Method::PUT,
                        page_path(&p.id)?,
                        edit_body(p, rename.then_some(text), &to)?,
                    ),
                    Target::Folder(from) => (
                        Method::POST,
                        format!("{API}/folders/move"),
                        json!({"from":from,"to":to,"agent":agent}),
                    ),
                }
            }
            Action::Delete(Target::Page(page)) => {
                revision(page)?;
                let path = page_path(&page.id)?;
                let page = Box::clone(page);
                self.knowledge.tree.busy = true;
                // DELETE has no base_version_id. Compare again after confirmation,
                // including path since moving a folder need not create a revision.
                self.note_request(
                    Method::GET,
                    path.clone(),
                    None,
                    w,
                    cx,
                    move |ws, res, w, cx| {
                        let result = match res {
                            Err(e) => Err(e.to_owned()),
                            Ok(v) if !same_revision(&page, &v) => {
                                Err("The page changed. Refresh and confirm again.".into())
                            }
                            Ok(_) => ws.check_explorer_target(&Target::Page(page.clone())),
                        };
                        if let Err(e) = result {
                            ws.knowledge.tree.busy = false;
                            ws.knowledge.tree.problem = Some(e);
                            return;
                        }
                        ws.explorer_write(Method::DELETE, path, None, w, cx);
                    },
                );
                return Ok(());
            }
            Action::Delete(Target::Folder(folder)) => (
                Method::POST,
                format!("{API}/folders/delete"),
                json!({"folder":folder,"agent":agent}),
            ),
            _ => return Ok(()),
        };
        self.explorer_write(method, path, Some(body), w, cx);
        Ok(())
    }

    pub(super) fn explorer_create(
        &mut self,
        name: String,
        folder: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.explorer_dismiss(w, cx);
        self.explorer_mode(false, w, cx);
        let tree = &mut self.knowledge.tree;
        let paths = tree
            .data
            .notes
            .iter()
            .map(|n| n.path.clone())
            .collect::<Vec<_>>();
        let path = kn::next_untitled_path(&folder, &paths, &name);
        let name = kn::name_of(&path);
        tree.data.reveal(&path);
        tree.reset_filter(w, cx);
        self.new_note(name, folder, w, cx);
    }

    fn explorer_write(
        &mut self,
        method: Method,
        path: String,
        body: Option<Value>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tree = &mut self.knowledge.tree;
        tree.busy = true;
        tree.problem = None;
        let generation = self.knowledge.generation;
        let to = body
            .as_ref()
            .and_then(|b| b["to"].as_str())
            .map(str::to_string);
        self.note_request(method, path, body, w, cx, move |ws, res, w, cx| {
            let note = &mut ws.knowledge;
            let tree = &mut note.tree;
            tree.busy = false;
            let result = match res {
                Err(e) => {
                    tree.problem = Some(e.into());
                    return;
                }
                Ok(v) => v,
            };
            let action = tree.dialog.take();
            let current = generation == note.generation && !note.saving && !note.dirty;
            let mut reload = false;
            let mut open = None;
            let mut deleted = vec![];
            match action {
                Some(Action::Delete(_)) => {
                    deleted = serde_json::from_value::<Vec<String>>(result["deleted"].clone())
                        .unwrap_or_default();
                    tree.data.preferences.pins.retain(|p| !deleted.contains(p));
                    tree.data.notes.retain(|p| !deleted.contains(&p.id));
                }
                Some(Action::Today | Action::Capture) => {
                    if matches!(action, Some(Action::Capture)) {
                        tree.capture.update(cx, |s, cx| s.set_value("", w, cx));
                    }
                    open = result["id"].as_str().map(str::to_string);
                }
                Some(
                    Action::Rename(Target::Folder(from)) | Action::Move(Target::Folder(from), _),
                ) => {
                    if let Some(to) = to {
                        tree.data.preferences.expanded = tree
                            .data
                            .preferences
                            .expanded
                            .iter()
                            .map(|p| kn::moved_path(p, &from, &to))
                            .collect();
                        tree.data.reveal(&to);
                    }
                    reload = result["moved"]
                        .as_array()
                        .is_some_and(|ids| ids.iter().any(|id| id.as_str() == note.id.as_deref()));
                }
                _ => reload = result["id"].as_str() == note.id.as_deref(),
            }
            if let Some(p) = result["path"].as_str() {
                tree.data.reveal(p);
            }
            tree.reset_filter(w, cx);
            if open.is_some() && tree.agent {
                tree.agent = false;
                tree.data.notes.clear();
                tree.rebuild(cx);
            }
            for id in deleted {
                ws.forget_note(id, w, cx);
            }
            ws.refresh_explorer(w, cx);
            if current {
                if let Some(id) = open {
                    ws.open_note(id, w, cx);
                } else if reload {
                    ws.reload_note(w, cx);
                }
            }
        });
    }
}

#[derive(IntoElement)]
struct Overlay {
    content: Div,
    workspace: WeakEntity<Workspace>,
}

impl RenderOnce for Overlay {
    fn render(self, w: &mut Window, _: &mut App) -> impl IntoElement {
        let size = w.viewport_size();
        let shade = div()
            .absolute()
            .inset_0()
            .bg(rgba(0x00000073))
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                cx.stop_propagation();
                let _ = self
                    .workspace
                    .update(cx, |ws, cx| ws.explorer_dismiss(w, cx));
            });
        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .p_4()
                    .w(size.width)
                    .h(size.height)
                    .child(shade)
                    .child(self.content.max_w_full().max_h(relative(1.)).occlude()),
            ),
        )
        .with_priority(2)
    }
}

impl Workspace {
    pub(super) fn explorer_overlay(
        &self,
        action: &Action,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut content = div()
            .flex()
            .flex_col()
            .w(px(580.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded(px(12.))
            .shadow_lg()
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .overflow_hidden()
            .capture_action(cx.listener(|ws, _: &input::Escape, w, cx| {
                ws.explorer_dismiss(w, cx);
                cx.stop_propagation();
            }));
        content = match action {
            Action::Switch => content.child(self.explorer_picker(cx)),
            Action::Preview(id) => content.child(self.explorer_file_view(id, cx)),
            _ => content
                .w(px(410.))
                .p_4()
                .gap_3()
                .child(self.explorer_form(action, cx)),
        };
        Overlay {
            content,
            workspace: cx.weak_entity(),
        }
    }

    fn explorer_form(&self, action: &Action, cx: &mut Context<Self>) -> Div {
        let tree = &self.knowledge.tree;
        let delete = matches!(action, Action::Delete(_));
        let blocked = action
            .target()
            .and_then(|t| self.check_explorer_target(t).err());
        let mut form = div().flex().flex_col().gap_3().min_h_0().child(
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(action.title()),
        );
        if let Some(target) = action.target() {
            form = form.child(
                div()
                    .text_color(rgb(MUTED))
                    .truncate()
                    .child(target.path().to_owned()),
            );
        }
        match action {
            Action::Capture => {
                form = form
                    .child(Textarea::new(&tree.capture).disabled(tree.busy))
                    .capture_action(cx.listener(|ws, e: &input::Enter, w, cx| {
                        if e.secondary {
                            ws.explorer_submit(w, cx);
                            cx.stop_propagation();
                        }
                    }));
            }
            Action::Delete(target) => {
                let message = match target {
                    Target::Page(_) => {
                        "This removes the page and its entire history. This can’t be undone."
                            .to_string()
                    }
                    Target::Folder(path) => {
                        let prefix = format!("{path}/");
                        let count = tree
                            .data
                            .notes
                            .iter()
                            .filter(|n| n.path.starts_with(&prefix))
                            .count();
                        format!(
                            "This removes every page under this folder ({count} currently listed), including all history. This can’t be undone."
                        )
                    }
                };
                form = form.child(message);
            }
            Action::Today => {}
            _ => {
                form = form
                    .child(
                        Input::new(&tree.field)
                            .aria_label(action.title())
                            .disabled(tree.busy),
                    )
                    .capture_action(cx.listener(|ws, _: &input::Enter, w, cx| {
                        ws.explorer_submit(w, cx);
                        cx.stop_propagation();
                    }));
                if let Action::New(parent) | Action::Folder(parent) = action {
                    let folder = if parent.is_empty() {
                        "Top level"
                    } else {
                        parent
                    };
                    let hint = if matches!(action, Action::Folder(_)) {
                        format!("{folder} · Starts with an Untitled document")
                    } else {
                        folder.to_string()
                    };
                    form = form.child(div().text_color(rgb(MUTED)).truncate().child(hint));
                }
                if let Action::Move(target, _) = action {
                    let folders =
                        kn::folder_paths(&kn::build_tree(&tree.data.notes, &[], true, false));
                    let targets = kn::move_targets(
                        &folders,
                        target.path(),
                        matches!(target, Target::Folder(_)),
                        &tree.field.read(cx).value(),
                    );
                    form = form.child(
                        div()
                            .id("kn-targets")
                            .max_h(px(156.))
                            .overflow_y_scroll()
                            .children(targets.into_iter().enumerate().map(|(i, f)| {
                                let label = if f.is_empty() {
                                    "Top level".into()
                                } else {
                                    f.clone()
                                };
                                div()
                                    .id(("kn-target", i))
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .truncate()
                                    .cursor_pointer()
                                    .hover(|v| v.bg(rgb(HOVER)))
                                    .child(label)
                                    .on_click(cx.listener(move |ws, _, w, cx| {
                                        if ws.knowledge.tree.busy {
                                            return;
                                        }
                                        ws.knowledge.tree.problem = None;
                                        ws.knowledge.tree.field.update(cx, |s, cx| {
                                            s.set_value(f.clone(), w, cx);
                                            s.focus(w, cx);
                                        });
                                        cx.notify();
                                    }))
                            })),
                    );
                }
            }
        }
        let submit = match action {
            Action::Delete(_) => "Delete",
            Action::Move(..) => "Move",
            Action::Rename(_) => "Rename",
            Action::Today => "Retry",
            Action::Capture => "Capture",
            _ => "Create",
        };
        form.when_some(blocked.clone().or_else(|| tree.problem.clone()), |v, e| {
            v.child(div().text_color(rgb(RED)).child(e))
        })
        .child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("kn-cancel")
                        .small()
                        .ghost()
                        .label("Cancel")
                        .disabled(tree.busy)
                        .on_click(cx.listener(|ws, _, w, cx| ws.explorer_dismiss(w, cx))),
                )
                .child(
                    Button::new("kn-submit")
                        .small()
                        .label(if tree.busy { "Working…" } else { submit })
                        .map(|b| if delete { b.danger() } else { b.primary() })
                        .disabled(tree.busy || blocked.is_some())
                        .on_click(cx.listener(|ws, _, w, cx| ws.explorer_submit(w, cx))),
                ),
        )
    }
}

use super::*;
use crate::live::{Client, terminal::Remote};
use std::path::PathBuf;
use vesper_terminal::{Launch, Program};

#[derive(Default)]
pub(in crate::shell) struct Catalog {
    client: Option<Client>,
    pub space: Option<String>,
    pub chat: Option<String>,
    pub filter: String,
    generation: u64,
    entries: Vec<(String, Choice)>,
    notice: String,
    pub(super) cursor: usize,
    pub scroll: ScrollHandle,
}

#[derive(Clone)]
pub(super) enum Choice {
    Tab(usize),
    Folder(PathBuf),
    Checkout(String, PathBuf),
    Ssh(String),
    Remote(Remote),
    Profile(usize),
    Lazy,
}

pub(super) fn fuzzy(label: &str, query: &str) -> bool {
    let text = label.to_lowercase();
    let mut chars = text.chars();
    query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .all(|c| chars.any(|x| c == x))
}
impl Workspace {
    pub(in crate::shell) fn terminal_picker(
        &mut self,
        filter: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal.update(cx, |t, cx| {
            t.catalog.filter = filter;
            t.show_picker(w, cx);
        });
    }
}

impl Terminal {
    pub(in crate::shell) fn service(
        &mut self,
        client: Option<Client>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.catalog.generation += 1;
        self.catalog.entries.clear();
        self.catalog.client = client;
        self.catalog.filter.clear();
        // When an account change removes the active VM, require an explicit
        // toggle before keystrokes can reach a surviving local shell.
        let removed = self
            .tabs
            .current()
            .is_some_and(|tab| matches!(tab.launch, Launch::Remote { .. }));
        self.tabs.disconnect_service();
        if self.visible && (removed || self.panel.is_some()) {
            self.act(TerminalAction::Hide, w, cx);
        } else {
            cx.notify();
        }
    }
    pub(super) fn show_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            self.visible = true;
            if w.window_handle() == self.parent_window {
                self.previous = w.focused(cx);
            }
            cx.emit(LayoutChanged);
        }
        if self.is_windowed() && self.window.is_none_or(|h| w.window_handle() != h.into()) {
            self.pending_picker = true;
            self.ensure_window(w, cx);
            return;
        }
        self.act(TerminalAction::Picker, w, cx);
    }
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.catalog.entries.clear();
        self.catalog.scroll = ScrollHandle::new();
        self.catalog.cursor = 0;
        self.catalog.generation += 1;
        let generation = self.catalog.generation;
        let folders = self.preferences.folders.clone();
        let space = self.catalog.space.clone();
        cx.spawn(async move |owner, cx| {
            let rows = cx
                .background_executor()
                .spawn(async move {
                    let mut rows = vec![];
                    for f in folders
                        .iter()
                        .filter(|f| f.space.is_none() || f.space == space || space.is_none())
                    {
                        if local::checked(&f.path, &folders).is_err() {
                            continue;
                        }
                        for (label, path) in local::worktrees(&f.path) {
                            rows.push((
                                format!("Worktree · {label} · {}", path.display()),
                                Choice::Folder(path),
                            ));
                        }
                    }
                    rows
                })
                .await;
            let _ = owner.update(cx, |t, cx| {
                if t.catalog.generation == generation {
                    t.catalog.entries.extend(rows);
                    cx.notify();
                }
            });
        })
        .detach();
        let Some(client) = self.catalog.client.clone() else {
            self.catalog.notice = "Service offline · local folders and SSH are available".into();
            return;
        };
        self.catalog.notice = "Looking for running VMs and active turns…".into();
        let chat = self.catalog.chat.clone();
        let runs = client.request(
            vesper_transport::Method::GET,
            "/api/v1/runs?state=all&include_chat=true".into(),
            None,
        );
        cx.spawn(async move |owner, cx| {
            let Ok(Ok(data)) = runs.recv().await else {
                return;
            };
            let _ = owner.update(cx, |t, cx| {
                if t.catalog.generation != generation {
                    return;
                }
                for r in data["runs"].as_array().into_iter().flatten() {
                    let (Some(path), Some(run)) = (r["workspace_path"].as_str(), r["id"].as_str())
                    else {
                        continue;
                    };
                    let here = if chat.is_some() && chat.as_deref() == r["chat_id"].as_str() {
                        "This chat"
                    } else {
                        "Checkout"
                    };
                    let title = r["work_title"].as_str().unwrap_or_default();
                    let branch = r["checkpoint_branch"].as_str().unwrap_or_default();
                    t.catalog.entries.push((
                        format!("{here} · {title} {branch} · {path}"),
                        Choice::Checkout(run.into(), path.into()),
                    ));
                }
                cx.notify();
            });
        })
        .detach();
        cx.spawn(async move |owner, cx| {
            let result = client.terminal_targets().await;
            let _ = owner.update(cx, |t, cx| {
                if t.catalog.generation != generation {
                    return;
                }
                t.catalog.notice = match result {
                    Ok(entries) => {
                        let empty = entries.is_empty();
                        t.catalog.entries.extend(
                            entries
                                .into_iter()
                                .map(|(title, remote)| (title, Choice::Remote(remote))),
                        );
                        if empty {
                            "No running Desktop VMs or eligible live turns".into()
                        } else {
                            String::new()
                        }
                    }
                    Err(e) => format!("{e} · local shells remain available"),
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn choices(&self, cx: &App) -> Vec<(String, Choice)> {
        let Some(Panel::Edit { field, .. }) = &self.panel else {
            return vec![];
        };
        let query = field.read(cx).value();
        let query = query.trim();
        if let Some(id) = query.strip_prefix("run ") {
            return self
                .catalog
                .entries
                .iter()
                .filter(|(_, choice)| match choice {
                    Choice::Remote(Remote::Turn { run, .. }) | Choice::Checkout(run, _) => {
                        run == id
                    }
                    _ => false,
                })
                .cloned()
                .collect();
        }
        if let Some(alias) = query.strip_prefix("ssh ") {
            return vec![(
                format!("Connect via SSH · {alias}"),
                Choice::Ssh(alias.to_owned()),
            )];
        }
        let mut rows = Vec::new();
        for (i, tab) in self.tabs.items().iter().enumerate() {
            rows.push((
                format!(
                    "{} · {}",
                    tab.launch.label(),
                    tab.title(&self.tabs.sessions)
                ),
                Choice::Tab(i),
            ));
        }
        for (i, p) in self.preferences.profiles.iter().enumerate() {
            rows.push((p.description(), Choice::Profile(i)));
        }
        for f in &self.preferences.folders {
            if self.catalog.space.is_none() || f.space.is_none() || f.space == self.catalog.space {
                rows.push((
                    format!("Folder · {}", f.path.display()),
                    Choice::Folder(f.path.clone()),
                ));
            }
        }
        rows.extend(self.catalog.entries.iter().cloned());
        rows.push(("LazyVim · isolated Neovim profile".into(), Choice::Lazy));
        rows.retain(|(title, _)| fuzzy(title, query));
        rows
    }

    pub(super) fn remote_launch(&self, target: &Remote) -> Result<Launch, String> {
        self.catalog
            .client
            .as_ref()
            .map(|client| client.terminal(target.clone()))
            .ok_or("Vesper is disconnected. Reconnect first.".into())
    }
    pub(super) fn open_launch(
        &mut self,
        launch: Result<Launch, String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let result = launch.and_then(|s| self.tabs.open(s).map_err(|e| format!("{e:#}")));
        if !self.visible {
            self.visible = true;
            if w.window_handle() == self.parent_window {
                self.previous = w.focused(cx);
            }
            cx.emit(LayoutChanged);
        }
        self.error = result.as_ref().err().cloned();
        if result.is_ok() {
            self.panel = None;
            if self.is_windowed() && self.window.is_none_or(|h| w.window_handle() != h.into()) {
                self.ensure_window(w, cx);
                cx.notify();
            } else {
                self.present(w, cx);
            }
        } else {
            cx.notify();
        }
        result.is_ok()
    }
    pub(super) fn pick(&mut self, choice: Choice, w: &mut Window, cx: &mut Context<Self>) {
        let launch = match choice {
            Choice::Tab(i) => {
                self.act(TerminalAction::Select(i), w, cx);
                return;
            }
            Choice::Profile(i) => {
                self.launch_profile(i, w, cx);
                return;
            }
            Choice::Folder(path) | Choice::Checkout(_, path) => {
                local::checked(&path, &self.preferences.folders).and_then(|cwd| {
                    if !cwd.is_dir() {
                        return Err("Choose a directory.".into());
                    }
                    let mut h = local::host()?;
                    h.cwd = cwd;
                    Ok(h.into())
                })
            }
            Choice::Ssh(alias) => local::host().map(|h| Launch::Local(h, Program::Ssh(alias))),
            Choice::Remote(target @ Remote::Turn { .. }) => {
                self.panel = Some(Panel::Step(target));
                self.take_focus(w, cx);
                cx.notify();
                return;
            }
            Choice::Remote(vm) => self.remote_launch(&vm),
            Choice::Lazy => local::host().and_then(|h| {
                if !local::installed(&local::lazy_path(&h.home)) {
                    return Err("Choose Set up LazyVim first.".into());
                }
                Ok(Launch::Local(
                    h,
                    Program::Editor {
                        argv: vec!["nvim".into()],
                        lazy: true,
                    },
                ))
            }),
        };
        self.open_launch(launch, w, cx);
    }
    pub(super) fn picker_key(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) {
        let rows = self.choices(cx);
        let max = rows.len().saturating_sub(1);
        let cursor = self.catalog.cursor.min(max);
        match key {
            "down" => self.catalog.cursor = (cursor + 1).min(max),
            "up" => self.catalog.cursor = cursor.saturating_sub(1),
            _ => {
                if let Some((_, choice)) = rows.get(cursor) {
                    self.pick(choice.clone(), w, cx);
                }
                return;
            }
        }
        self.catalog.scroll.scroll_to_item(self.catalog.cursor);
        cx.notify();
    }

    fn choose_folder(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Open in Terminal".into()),
        });
        let generation = self.catalog.generation;
        let space = self.catalog.space.clone();
        cx.spawn_in(w, async move |owner, cx| {
            let Ok(Ok(Some(paths))) = dialog.await else {
                return;
            };
            let _ = owner.update_in(cx, |t, w, cx| {
                if generation != t.catalog.generation {
                    return;
                }
                let mut first = None;
                for path in paths {
                    let Ok(path) = path.canonicalize() else {
                        continue;
                    };
                    if !path.is_dir() || path.parent().is_none() {
                        continue;
                    }
                    first.get_or_insert(path.clone());
                    let f = local::Folder {
                        path,
                        space: space.clone(),
                    };
                    if !t.preferences.folders.contains(&f) {
                        t.preferences.folders.push(f);
                    }
                }
                if let Some(path) = first {
                    cx.emit(LayoutChanged);
                    t.pick(Choice::Folder(path), w, cx);
                } else {
                    t.error = Some("Choose a readable directory below the filesystem root.".into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn edit_selection(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let launch = (|| {
            let tab = self.tabs.current().ok_or("Choose a local tab.")?;
            let host = tab
                .launch
                .local()
                .ok_or("Opening files requires a local shell.")?;
            let selection = self
                .tabs
                .sessions
                .get(tab.focus)
                .and_then(|s| s.inspect(|g| g.selection_to_string()))
                .ok_or("Select a file path first.")?;
            local::editor(host, &selection, &self.preferences.folders)
        })();
        self.open_launch(launch, w, cx);
    }
}

impl Terminal {
    pub(super) fn destination_view(
        &self,
        field: &Entity<InputState>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let rows = self.choices(cx);
        let cursor = self.catalog.cursor.min(rows.len().saturating_sub(1));
        let lazy = local::host().is_ok_and(|h| local::installed(&local::lazy_path(&h.home)));
        div().size_full().flex().flex_col().bg(rgb(SURFACE)).p_2().gap_1()
            .child(div().flex().gap_1().items_center()
                .child(div().flex_1().min_w_0().child(Input::new(field).small()))
                .child(view::button(cx,"Open",TerminalAction::Apply).disabled(rows.is_empty()))
                .child(view::button(cx,"Cancel",TerminalAction::Cancel)))
            .child(div().id("destination-list").debug_selector(||"destination-list".into()).flex_1().min_h_0().overflow_y_scroll()
                .track_scroll(&self.catalog.scroll).children(rows.into_iter().enumerate().map(|(i,(label,choice))|{
                    let action=choice.clone();
                    let mut row=div().flex().items_center().w_full().gap_1().rounded_md().when(i==cursor,|v|v.bg(rgb(style::SELECTED)))
                        .child(div().id(("destination",i)).flex_1().min_w_0().p_2().truncate().cursor_pointer().hover(|v|v.bg(rgb(style::HOVER)))
                            .child(label).on_click(cx.listener(move|t,_,w,cx|t.pick(action.clone(),w,cx))));
                    let aux=Button::new(("destination-action",i)).small().ghost();
                    match choice{
                        Choice::Profile(idx)=>row=row.child(aux.label("Edit").on_click(cx.listener(move|t,_,w,cx|t.profile_form(Some(idx),None,w,cx)))),
                        Choice::Remote(vm@Remote::Desktop{..})=>row=row.child(aux.label("Save profile").on_click(cx.listener(move|t,_,w,cx|t.profile_form(None,Some(vm.clone()),w,cx)))),
                        Choice::Folder(path) if self.preferences.folders.iter().any(|f|f.path==path)=>row=row.child(aux.label("Forget").on_click(cx.listener(move|t,_,_,cx|{
                            t.preferences.folders.retain(|f|f.path!=path || (t.catalog.space.is_some() && f.space.is_some() && t.catalog.space!=f.space));
                            t.refresh(cx);cx.emit(LayoutChanged);cx.notify();
                        }))),
                        _=>{}
                    }
                    row
                })).when(!self.catalog.notice.is_empty(),|v|v.child(div().p_2().text_color(rgb(MUTED)).child(self.catalog.notice.clone())))
                .child(div().p_2().text_color(rgb(MUTED)).child("Type ssh user@host to connect. Open folder remembers local access for this Space."))
            )
                .child(div().mt_1().id("destination-actions").flex().flex_none().overflow_x_scroll().gap_1()
                    .child(Button::new("add-folder").small().flex_none().label("Open folder…").on_click(cx.listener(|t,_,w,cx|t.choose_folder(w,cx))))
                    .child(Button::new("new-profile").small().flex_none().label("New profile…").on_click(cx.listener(|t,_,w,cx|t.profile_form(None,None,w,cx))))
                    .child(Button::new("lazyvim").small().flex_none().label(if lazy{"Remove LazyVim…"}else{"Set up LazyVim…"}).on_click(cx.listener(move|t,_,w,cx|{
                        t.panel=Some(Panel::Lazy(lazy));t.take_focus(w,cx);cx.notify();
                    })))
                    .child(view::button(cx,"Refresh",TerminalAction::Picker)))
            .into_any_element()
    }

    pub(super) fn lazy_confirm(&mut self, remove: bool, cx: &mut Context<Self>) {
        let Ok(host) = local::host() else {
            return;
        };
        self.panel = None;
        self.error = Some(
            if remove {
                "Removing LazyVim…"
            } else {
                "Downloading the LazyVim starter…"
            }
            .into(),
        );
        cx.notify();
        cx.spawn(async move |owner, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { local::lazy_setup(&local::lazy_path(&host.home), remove) })
                .await;
            let _ = owner.update(cx, |t, cx| {
                t.error = Some(result.unwrap_or_else(|e| e));
                cx.notify();
            });
        })
        .detach();
    }
}

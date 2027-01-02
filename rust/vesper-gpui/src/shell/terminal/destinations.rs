use super::*;
use crate::live::{Client, terminal::Remote};
use std::path::PathBuf;
use vesper_terminal::{Launch, Program};

#[derive(Default)]
struct RunLookup {
    id: Option<String>,
    loading: bool,
    state: Option<String>,
    unavailable_path: Option<String>,
    error: Option<String>,
}

#[derive(Default)]
pub(in crate::shell) struct Catalog {
    client: Option<Client>,
    pub space: Option<String>,
    pub chat: Option<String>,
    pub filter: String,
    generation: u64,
    entries: Vec<(String, Choice)>,
    notice: String,
    runs_loading: bool,
    targets_loading: bool,
    run_lookup: RunLookup,
    pub(super) cursor: usize,
    pub scroll: ScrollHandle,
}

fn checkout_label(chat: Option<&str>, r: &Value, path: &str) -> String {
    let here = if chat.is_some() && chat == r["chat_id"].as_str() {
        "This chat"
    } else {
        "Checkout"
    };
    let title = r["work_title"].as_str().unwrap_or_default();
    let branch = r["checkpoint_branch"].as_str().unwrap_or_default();
    format!("{here} · {title} {branch} · {path}")
}

fn push_checkout(entries: &mut Vec<(String, Choice)>, label: String, run: String, path: PathBuf) {
    if entries
        .iter()
        .any(|(_, choice)| matches!(choice, Choice::Checkout(existing, _) if existing == &run))
    {
        return;
    }
    entries.push((label, Choice::Checkout(run, path)));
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
    pub(super) fn refresh(&mut self, run_filter: Option<&str>, cx: &mut Context<Self>) {
        self.catalog.entries.clear();
        self.catalog.scroll = ScrollHandle::new();
        self.catalog.cursor = 0;
        self.catalog.generation += 1;
        self.catalog.runs_loading = false;
        self.catalog.targets_loading = false;
        self.catalog.run_lookup = RunLookup::default();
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
        self.catalog.runs_loading = true;
        self.catalog.targets_loading = true;
        self.catalog.notice = "Looking for running VMs and active turns…".into();
        let chat = self.catalog.chat.clone();
        let runs = client.request(
            vesper_transport::Method::GET,
            "/api/v1/runs?state=all&include_chat=true".into(),
            None,
        );
        let chat_for_runs = chat.clone();
        cx.spawn(async move |owner, cx| {
            let candidates = match runs.recv().await {
                Ok(Ok(data)) => data["runs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| {
                        let (Some(path), Some(run)) =
                            (r["workspace_path"].as_str(), r["id"].as_str())
                        else {
                            return None;
                        };
                        Some((
                            checkout_label(chat_for_runs.as_deref(), r, path),
                            run.to_owned(),
                            PathBuf::from(path),
                        ))
                    })
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            };
            let local_rows = cx
                .background_executor()
                .spawn(async move {
                    candidates
                        .into_iter()
                        .filter(|(_, _, path)| path.is_dir())
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = owner.update(cx, |t, cx| {
                if t.catalog.generation != generation {
                    return;
                }
                t.catalog.runs_loading = false;
                for (label, run, path) in local_rows {
                    push_checkout(&mut t.catalog.entries, label, run, path);
                }
                cx.notify();
            });
        })
        .detach();
        if let Some(target_run) = run_filter.map(str::to_owned) {
            self.catalog.run_lookup = RunLookup {
                id: Some(target_run.clone()),
                loading: true,
                ..Default::default()
            };
            let run_req = client.request(
                vesper_transport::Method::GET,
                format!("/api/v1/runs/{target_run}?after={}", i64::MAX),
                None,
            );
            let chat_for_run = chat;
            cx.spawn(async move |owner, cx| match run_req.recv().await {
                Ok(Ok(data)) => {
                    let r = &data["run"];
                    let state = r["state"].as_str().map(str::to_owned);
                    let workspace_path = r["workspace_path"]
                        .as_str()
                        .filter(|p| !p.is_empty())
                        .map(str::to_owned);
                    let label = workspace_path
                        .as_deref()
                        .map(|p| checkout_label(chat_for_run.as_deref(), r, p));
                    let path_is_local = if let Some(path) = workspace_path.clone() {
                        cx.background_executor()
                            .spawn(async move { PathBuf::from(path).is_dir() })
                            .await
                    } else {
                        false
                    };
                    let _ = owner.update(cx, |t, cx| {
                        if t.catalog.generation != generation {
                            return;
                        }
                        t.catalog.run_lookup.loading = false;
                        t.catalog.run_lookup.state = state;
                        if let Some(path) = workspace_path {
                            if path_is_local {
                                push_checkout(
                                    &mut t.catalog.entries,
                                    label.unwrap_or_else(|| format!("Checkout · {path}")),
                                    target_run,
                                    PathBuf::from(path),
                                );
                            } else {
                                t.catalog.run_lookup.unavailable_path = Some(path);
                            }
                        }
                        cx.notify();
                    });
                }
                Ok(Err(err)) => {
                    let _ = owner.update(cx, |t, cx| {
                        if t.catalog.generation != generation {
                            return;
                        }
                        t.catalog.run_lookup.loading = false;
                        t.catalog.run_lookup.error = Some(err.to_string());
                        cx.notify();
                    });
                }
                Err(_) => {
                    let _ = owner.update(cx, |t, cx| {
                        if t.catalog.generation != generation {
                            return;
                        }
                        t.catalog.run_lookup.loading = false;
                        t.catalog.run_lookup.error = Some("Service unavailable".into());
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        cx.spawn(async move |owner, cx| {
            let result = client.terminal_targets().await;
            let _ = owner.update(cx, |t, cx| {
                if t.catalog.generation != generation {
                    return;
                }
                t.catalog.targets_loading = false;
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
        if let Some(id) = query.strip_prefix("run ").map(str::trim) {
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
            Choice::Folder(path) => {
                local::checked(&path, &self.preferences.folders).and_then(|cwd| {
                    if !cwd.is_dir() {
                        return Err("Choose a directory.".into());
                    }
                    let mut h = local::host()?;
                    h.cwd = cwd;
                    Ok(h.into())
                })
            }
            Choice::Checkout(_, path) => match local::checked(&path, &self.preferences.folders) {
                Ok(cwd) => {
                    if !cwd.is_dir() {
                        Err("Choose a directory.".into())
                    } else {
                        local::host().map(|mut h| {
                            h.cwd = cwd;
                            h.into()
                        })
                    }
                }
                Err(_) => match local::checkout(&path) {
                    Ok(real) => {
                        self.panel = Some(Panel::Checkout(real));
                        self.take_focus(w, cx);
                        cx.notify();
                        return;
                    }
                    Err(err) => Err(err),
                },
            },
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
    fn run_empty_state(&self, run_id: &str) -> (bool, String) {
        if self.catalog.client.is_none() {
            return (
                false,
                "Vesper is disconnected. Reconnect to look up this run’s terminal destinations."
                    .into(),
            );
        }
        let lookup_matches = self.catalog.run_lookup.id.as_deref() == Some(run_id);
        let loading = self.catalog.targets_loading
            || self.catalog.runs_loading
            || (lookup_matches && self.catalog.run_lookup.loading);
        if loading {
            return (
                true,
                "Looking for this run’s checkout and live terminal…".into(),
            );
        }
        if lookup_matches {
            if let Some(path) = &self.catalog.run_lookup.unavailable_path {
                return (
                    false,
                    format!(
                        "This run’s checkout ({path}) isn’t on this Mac. It may live on a remote runner or have been cleaned up."
                    ),
                );
            }
            if let Some(err) = &self.catalog.run_lookup.error {
                return (false, format!("Couldn’t look up this run ({err})."));
            }
            if self
                .catalog
                .run_lookup
                .state
                .as_deref()
                .is_some_and(|s| s != "running")
            {
                return (
                    false,
                    "No terminal is available for this run. Live MicroVM shells are only available while a turn is running, and this run has no local checkout folder on this Mac."
                        .into(),
                );
            }
            if self.catalog.run_lookup.state.as_deref() == Some("running") {
                return (
                    false,
                    "No live terminal or local checkout folder is available for this run on this Mac."
                        .into(),
                );
            }
        }
        (false, "No terminal destination found for this run.".into())
    }

    pub(super) fn destination_view(
        &self,
        field: &Entity<InputState>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let rows = self.choices(cx);
        let empty = rows.is_empty();
        let query = field.read(cx).value();
        let run_filter = query
            .trim()
            .strip_prefix("run ")
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let cursor = self.catalog.cursor.min(rows.len().saturating_sub(1));
        let lazy = local::host().is_ok_and(|h| local::installed(&local::lazy_path(&h.home)));
        let clear_field = field.clone();
        let run_empty = run_filter
            .filter(|_| empty)
            .map(|id| self.run_empty_state(id));
        div().size_full().flex().flex_col().bg(rgb(SURFACE)).p_2().gap_1()
            .child(div().flex().gap_1().items_center()
                .child(div().flex_1().min_w_0().child(Input::new(field).small()))
                .child(view::button(cx,"Open",TerminalAction::Apply).disabled(empty))
                .child(view::button(cx,"Cancel",TerminalAction::Cancel)))
            .child(div().id("destination-list").debug_selector(||"destination-list".into()).flex_1().min_h_0().overflow_y_scroll()
                .track_scroll(&self.catalog.scroll).children(rows.into_iter().enumerate().map(|(i,(label,choice))|{
                    let action=choice.clone();
                    let mut row=div().flex().items_center().w_full().gap_1().rounded_md().when(i==cursor,|v|v.bg(rgb(style::SELECTED)))
                        .child(div().id(("destination",i)).tab_index(0).role(Role::Button).aria_label(label.clone()).focus(|v|v.border_2().border_color(rgb(style::BLUE))).flex_1().min_w_0().p_2().truncate().cursor_pointer().hover(|v|v.bg(rgb(style::HOVER)))
                            .child(label).on_click(cx.listener(move|t,_,w,cx|t.pick(action.clone(),w,cx))));
                    let aux=Button::new(("destination-action",i)).small().ghost();
                    match choice{
                        Choice::Profile(idx)=>row=row.child(aux.label("Edit").on_click(cx.listener(move|t,_,w,cx|t.profile_form(Some(idx),None,w,cx)))),
                        Choice::Remote(vm@Remote::Desktop{..})=>row=row.child(aux.label("Save profile").on_click(cx.listener(move|t,_,w,cx|t.profile_form(None,Some(vm.clone()),w,cx)))),
                        Choice::Folder(path) if self.preferences.folders.iter().any(|f|f.path==path)=>row=row.child(aux.label("Forget").on_click(cx.listener(move|t,_,_,cx|{
                            t.preferences.folders.retain(|f|f.path!=path || (t.catalog.space.is_some() && f.space.is_some() && t.catalog.space!=f.space));
                            t.refresh(None,cx);cx.emit(LayoutChanged);cx.notify();
                        }))),
                        _=>{}
                    }
                    row
                }))
                .when_some(run_empty.clone(), |v, (loading, message)| {
                    v.child(
                        div()
                            .debug_selector(|| "destination-run-empty".into())
                            .p_2()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().text_color(rgb(MUTED)).child(message))
                            .when(!loading, |d| {
                                let clear = clear_field.clone();
                                d.child(
                                    div().flex().child(
                                        Button::new("clear-destination-filter")
                                            .debug_selector(|| "clear-destination-filter".into())
                                            .small()
                                            .label("Show all destinations")
                                            .on_click(cx.listener(move |t, _, w, cx| {
                                                clear.update(cx, |f, cx| f.set_value("", w, cx));
                                                w.focus(&clear.focus_handle(cx), cx);
                                                t.catalog.cursor = 0;
                                                t.catalog.scroll.scroll_to_item(0);
                                                cx.notify();
                                            })),
                                    ),
                                )
                            }),
                    )
                })
                .when(run_empty.is_none() && !self.catalog.notice.is_empty(),|v|v.child(div().p_2().text_color(rgb(MUTED)).child(self.catalog.notice.clone())))
                .when(run_empty.is_none(), |v| {
                    v.child(div().p_2().text_color(rgb(MUTED)).child("Type ssh user@host to connect. Open folder remembers local access for this Space."))
                })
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

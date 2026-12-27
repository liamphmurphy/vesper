use super::*;
use crate::live::terminal::Remote;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use vesper_terminal::{Launch, Program};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Profile {
    pub name: String,
    pub shortcut: String,
    layout: layout::Layout,
    directory: String,
    shell: String,
    command: String,
    ssh: String,
    desktop: Option<Remote>,
}

impl Profile {
    pub fn description(&self) -> String {
        let dest = if let Some(vm) = &self.desktop {
            vm.label()
        } else if !self.ssh.is_empty() {
            format!("SSH · {}", self.ssh)
        } else {
            "Host".to_owned()
        };
        format!(
            "{} · {dest} · {}  {}",
            self.name,
            self.layout.dock.label(),
            self.shortcut
        )
    }
    fn launch(&self, t: &Terminal) -> Result<Launch, String> {
        if let Some(vm) = &self.desktop {
            if !matches!(vm, Remote::Desktop { .. }) {
                return Err("Run profiles expire with their turn.".into());
            }
            return t.remote_launch(vm);
        }
        let mut host = local::host()?;
        if !self.ssh.is_empty() {
            vesper_terminal::validate_ssh(&self.ssh).map_err(|e| e.to_string())?;
            return Ok(Launch::Local(host, Program::Ssh(self.ssh.clone())));
        }
        if !self.directory.is_empty() {
            let path = PathBuf::from(&self.directory);
            if !path.is_absolute()
                || !path.is_dir()
                || path.canonicalize().ok().as_ref() != Some(&path)
            {
                return Err("Use the full, resolved path of an existing host directory.".into());
            }
            host.cwd = path;
        }
        if !self.shell.is_empty() {
            let path = PathBuf::from(&self.shell);
            if !path.is_absolute() || !path.is_file() {
                return Err("Choose an existing shell by absolute path.".into());
            }
            host.shell = path;
        }
        let program = if self.command.is_empty() {
            Program::Login
        } else {
            Program::Startup(self.command.clone())
        };
        Ok(Launch::Local(host, program))
    }
}

pub(super) struct Form {
    index: Option<usize>,
    fields: Vec<Entity<InputState>>,
    dock: Dock,
    desktop: Option<Remote>,
}

impl Terminal {
    pub(super) fn profile_form(
        &mut self,
        index: Option<usize>,
        desktop: Option<Remote>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = index.and_then(|i| self.preferences.profiles.get(i));
        let values = saved
            .map(|p| {
                [
                    p.name.as_str(),
                    &p.shortcut,
                    &p.directory,
                    &p.shell,
                    &p.command,
                    &p.ssh,
                ]
            })
            .unwrap_or([""; 6]);
        let fields: Vec<_> = values
            .into_iter()
            .map(|v| cx.new(|cx| InputState::new(w, cx).default_value(v.to_owned())))
            .collect();
        let dock = saved
            .map(|p| p.layout.dock)
            .unwrap_or(self.preferences.layout.dock);
        let desktop = desktop.or_else(|| saved.and_then(|p| p.desktop.clone()));
        w.focus(&fields[0].focus_handle(cx), cx);
        self.panel = Some(Panel::Profile(Form {
            index,
            fields,
            dock,
            desktop,
        }));
        self.error = None;
        cx.notify();
    }

    fn read_form(&self, cx: &App) -> Result<Profile, String> {
        let Some(Panel::Profile(f)) = &self.panel else {
            return Err("Profile closed".into());
        };
        let field = |i: usize| f.fields[i].read(cx).value().trim().to_string();
        let name = field(0);
        if name.is_empty() || name.chars().count() > 60 {
            return Err("Enter a name of 1–60 characters.".into());
        }
        let mut shortcut = field(1);
        if !shortcut.is_empty() {
            let k = Keystroke::parse_with_os(&shortcut, cx.platform_info().os)
                .map_err(|_| "Use a shortcut such as ctrl-alt-9.")?;
            let mut prefs = self.preferences.clone();
            if let Some(i) = f.index {
                prefs.profiles.remove(i);
            }
            if let Some(conflict) = prefs.conflict(&k, cx, None) {
                return Err(conflict);
            }
            prefs.assign(Shortcut::Focus, &k, cx)?;
            shortcut = k.unparse(cx.platform_info().os);
        }
        let mut layout = self.preferences.layout;
        layout.dock = f.dock;
        let p = Profile {
            name,
            shortcut,
            layout,
            directory: field(2),
            shell: field(3),
            command: field(4),
            ssh: field(5),
            desktop: f.desktop.clone(),
        };
        if !p.ssh.is_empty()
            && (!p.directory.is_empty() || !p.command.is_empty() || !p.shell.is_empty())
        {
            return Err(
                "SSH uses the remote login shell. Clear the local directory, shell and command."
                    .into(),
            );
        }
        p.launch(self)?;
        Ok(p)
    }

    pub(super) fn save_profile(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        match self.read_form(cx) {
            Ok(profile) => {
                if let Some(Panel::Profile(Form { index: Some(i), .. })) = &self.panel {
                    self.preferences.profiles[*i] = profile;
                } else {
                    self.preferences.profiles.push(profile);
                }
                cx.emit(LayoutChanged);
                self.act(TerminalAction::Picker, w, cx);
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    pub(super) fn launch_profile(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.preferences.profiles.get(i).cloned() else {
            return;
        };
        let launch = p.launch(self);
        if self.open_launch(launch, w, cx) {
            if let Some(t) = self.tabs.current_mut() {
                t.name = Some(p.name);
            }
            self.maximized = false;
            let dock = p.layout.dock;
            self.preferences.layout.apply_profile(p.layout);
            self.place(dock, w, cx);
        }
    }
}

impl Form {
    pub(super) fn render(&self, cx: &Context<Terminal>) -> AnyElement {
        let mut root = div()
            .size_full()
            .id("profile-form")
            .overflow_y_scroll()
            .p_3()
            .bg(rgb(SURFACE))
            .child(
                div().font_weight(FontWeight::SEMIBOLD).child(
                    self.desktop
                        .as_ref()
                        .map(Remote::label)
                        .unwrap_or_else(|| "Terminal profile".into()),
                ),
            );
        for (i, label) in [
            "Name",
            "Shortcut · optional, e.g. ctrl-alt-9",
            "Host directory · defaults to home",
            "Shell · defaults to your login shell",
            "Startup command · runs on launch, split and restart",
            "SSH alias or user@host · leave blank for Host",
        ]
        .into_iter()
        .enumerate()
        {
            if i > 1 && self.desktop.is_some() {
                break;
            }
            root = root
                .child(div().mt_2().child(label))
                .child(Input::new(&self.fields[i]).small());
        }
        root.child(
            div()
                .mt_2()
                .child("Save the current size for this position"),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(Dock::ALL.into_iter().map(|dock| {
                    Button::new(dock.label())
                        .small()
                        .label(dock.label())
                        .when(self.dock == dock, |b| b.primary())
                        .on_click(cx.listener(move |t, _, _, cx| {
                            if let Some(Panel::Profile(f)) = &mut t.panel {
                                f.dock = dock;
                                cx.notify();
                            }
                        }))
                })),
        )
        .child(
            div()
                .mt_2()
                .flex()
                .gap_2()
                .child(
                    Button::new("save-profile")
                        .small()
                        .primary()
                        .label("Save profile")
                        .on_click(cx.listener(|t, _, w, cx| t.save_profile(w, cx))),
                )
                .child(view::button(cx, "Cancel", TerminalAction::Picker))
                .when_some(self.index, |v, i| {
                    v.child(
                        Button::new("remove-profile")
                            .small()
                            .danger()
                            .label("Delete profile")
                            .on_click(cx.listener(move |t, _, w, cx| {
                                t.preferences.profiles.remove(i);
                                cx.emit(LayoutChanged);
                                t.act(TerminalAction::Picker, w, cx)
                            })),
                    )
                }),
        )
        .into_any_element()
    }
}

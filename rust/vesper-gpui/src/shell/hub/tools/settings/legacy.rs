use super::*;
impl Workspace {
    pub(super) fn appearance_settings(&self, cx: &Cx) -> Div {
        let a = self.hub.appearance;
        let sizes = |key: &'static str, title: &'static str, hint: &'static str, current: u8| {
            let mut d = row().flex_wrap().child(setting(title, hint));
            for (i, label) in [(1, "Small"), (0, "Medium"), (2, "Large")] {
                d = d.child(
                    tab((key, i as usize), label, current == i).on_click(cx.listener(
                        move |s, _, _, cx| {
                            if key == "chat-font" {
                                s.hub.appearance.font = i
                            } else {
                                s.hub.appearance.avatar = i
                            }
                            for d in &s.pages {
                                d.scroll.invalidate()
                            }
                            cx.notify()
                        },
                    )),
                )
            }
            d
        };
        stack()
            .gap_4()
            .child(
                card()
                    .child(label("Conversation"))
                    .child(sizes(
                        "chat-font",
                        "Chat text",
                        "Adjust the size of messages in this window.",
                        a.font,
                    ))
                    .child(toggle(
                        "Wide transcript",
                        "Use more of the window for long answers.",
                        a.wide,
                        cx,
                        |s| {
                            s.hub.appearance.wide ^= true;
                            for d in &s.pages {
                                d.scroll.invalidate()
                            }
                        },
                    ))
                    .child(toggle(
                        "Higher contrast",
                        "Increase the contrast of your message bubbles.",
                        a.contrast,
                        cx,
                        |s| s.hub.appearance.contrast ^= true,
                    ))
                    .child(toggle(
                        "Reduce motion",
                        "Use still avatars and activity scenes.",
                        a.still,
                        cx,
                        |s| s.hub.appearance.still ^= true,
                    )),
            )
            .when(self.desktop.preferences.is_null(), |d| {
                d.child(card().child(label("Window")).child(toggle(
                    "Compact tabs",
                    "Fit more tabs in the toolbar.",
                    self.compact,
                    cx,
                    |s| s.compact ^= true,
                )))
            })
    }
    pub(super) fn desktop_settings(&self, page: &str, cx: &Cx) -> Div {
        if host::managed() && matches!(page, "files" | "workspaces" | "security") {
            return div();
        }
        let mut d = card();
        match page {
            "sign-in" | "security" => {
                d = d.child(setting("Connected server", self.account.server.clone())).child(muted(
                    if crate::shell::host::managed() {"Vesper uses the active Mac profile. Drafts are encrypted separately for each account."} else {"Sign out forgets the local credential and quits the app."},
                ));
                for p in self.hub.rows("Profiles", "profiles") {
                    d = d.child(setting(field(p, "display_name"), string(p, "kind")))
                }
                if crate::shell::host::managed() {
                    d = d.child(setting("Connection", if self.desktop.embedded {"Local server"}else{"Remote profile"}));
                } else if self.client.is_some() {
                    d = d.child(link("forget", "Sign out…", cx, |s, _, _| s.desktop.sign_out = true))
                } else {
                    d = d.child(link("connect", "Connect…", cx, |s, _, _| s.account.showing = true))
                }
            }
            "general" => {
                let window_card = card()
                    .child(toggle("Show sidebar", "Keep navigation visible alongside the active page.", self.sidebar_open, cx, |s| {
                        s.sidebar_open ^= true
                    }))
                    .child(toggle("Show inspector", "Keep the inspector open for chats.", self.inspector, cx, |s| s.inspector ^= true))
                    .when(self.desktop.preferences.is_null(), |d| d.child(toggle("Compact tabs", "Use narrower tab labels.", self.compact, cx, |s| s.compact ^= true)));
                return pref_body()
                    .child(self.server_profiles_section(cx))
                    .child(window_card);
            }
            "notifications" => {
                d = d
                    .child(toggle(
                        "Needs You badge",
                        "Display the unread count in the window toolbar.",
                        !self.hub.appearance.hide_badge,
                        cx,
                        |s| {
                            s.hub.appearance.hide_badge ^= true;
                            s.update_badge()
                        },
                    ))
                    .child(link("mission", "Open Mission Control", cx, |s, w, cx| s.show_route(Route::Mission, w, cx)))
            }
            "backups" => {
                let v = self.hub.data("Backup encryption");
                if v.is_object() {
                    let encrypted=v["enabled"]==true;
                    d=d.child(setting("Export encryption", if encrypted {"Enabled"}else{"Disabled"}))
                    .child(muted("Keep your password safe. Without it, encrypted backups cannot be recovered."))
                    .child(link("backup-password",if encrypted {"Change Password…"}else{"Set Password…"},cx,|s,w,cx|{
                        s.form("Encrypt future backups","Save Password",vec![Field("Password",String::new(),0),Field("Confirm password",String::new(),0)],w,cx,|s,f,w,cx|{
                            let password=&f["Password"];
                            if !(8..=256).contains(&password.chars().count()) {return Err("Use 8 to 256 characters.".into())}
                            if password!=&f["Confirm password"] {return Err("Passwords do not match.".into())}
                            s.hub_write(Method::PUT,"instance/backup-encryption".into(),Some(json!({"password":password})),w,cx);
                            Ok(())
                        })
                    }))
                    .when(encrypted,|d|d.child(link("clear-password","Turn Off…",cx,|s,_,cx|s.ask("Turn off encryption for future backups? Existing backups still need their passwords.".into(),Method::DELETE,"instance/backup-encryption".into(),None,cx)).text_color(rgb(RED))))
                }
                if self.desktop.preferences.is_object(){return d;}
                if crate::shell::host::managed() {
                    d=d.child(link("export-instance","Export backup…",cx,|_,_,cx|crate::shell::host::send("export",cx)))
                       .child(link("import-instance","Import backup…",cx,|_,_,cx|crate::shell::host::send("import",cx)));
                } else { d=d.child(muted("Backups are managed on the server host.")); }
            }
            "files" if !host::managed() => {
                d = d
                    .child(setting(
                        "Files & Links",
                        "Open uploaded documents and media in Library. External links open with your system browser.",
                    ))
                    .child(link("library", "Open Library", cx, |s, w, cx| s.show_route(Route::Library, w, cx)))
            }
            "workspaces" if !host::managed() => {
                d = d.child(setting(
                    "Terminal & Editor",
                    "Open Desktops to attach to a running Linux terminal. Local editor and shell preferences use the system defaults.",
                ))
            }
            "updates" if crate::shell::host::managed() => {
                d=d.child(setting("Vesper",include_str!("../../../../../../../VERSION").trim()))
                   .child(link("check-updates","Check for updates…",cx,|_,_,cx|crate::shell::host::send("updates",cx)));
            }
            "updates" => {
                d = d
                    .child(setting(
                        "Vesper GPUI",
                        format!("Development build {} · {}", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH),
                    ))
                    .child(muted("This bundle is updated by the GPUI build script. It does not replace the installed Vesper app."))
            }
            _ => {}
        }
        d
    }
}

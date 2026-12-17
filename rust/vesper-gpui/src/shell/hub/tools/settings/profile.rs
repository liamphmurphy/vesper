use super::*;
use crate::shell::style as hig;

pub(super) fn avatar_path(user: &Value) -> Option<String> {
    let id = field(user, "id");
    if !valid(id) {
        return None;
    }
    let expected = format!("/api/v1/users/{id}/avatar");
    let url = field(user, "avatar_url");
    (url == expected
        || url
            .strip_prefix(&expected)
            .and_then(|s| s.strip_prefix("?v="))
            .is_some_and(valid))
    .then(|| url.into())
}

fn owner_credentials(
    login: &str,
    password: &str,
    confirmation: Option<&str>,
) -> Result<Value, String> {
    let login = required(login.trim())?;
    if !login
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._@-".contains(c))
    {
        return Err(
            "Use letters, digits, periods, underscores, @ or hyphens in the username.".into(),
        );
    }
    if !(8..=256).contains(&password.chars().count()) {
        return Err("Use 8 to 256 characters for your password.".into());
    }
    if confirmation.is_some_and(|confirm| confirm != password) {
        return Err("Passwords don’t match. Enter the same password in both fields.".into());
    }
    Ok(json!({"login":login,"password":password}))
}

impl Workspace {
    // Keep the profile picture outside the small, evictable attachment cache.
    pub(in crate::shell) fn update_chat_profile(
        &mut self,
        user: &Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.account.name = string(user, "name");
        let path = avatar_path(user);
        if path == self.account.photo_path && self.account.photo.is_some() {
            return;
        }
        self.account.photo = None;
        self.account.photo_path = path.clone();
        if let Some(path) = path {
            if let Ok(Some(image)) = self.media.picture(&path) {
                self.account.photo = Some(image);
            } else {
                self.load_preview(path, w, cx);
            }
        }
    }

    pub(in crate::shell::hub::tools) fn init_owner_fields(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.hub.tools.prefs.page != "sign-in" {
            return;
        }
        let login = string(self.hub.data("Owner"), "login");
        self.hub.tools.prefs.personal.fields = Some(std::array::from_fn(|i| {
            let value = if i == 0 { login.clone() } else { String::new() };
            let input = cx.new(|cx| InputState::new(w, cx).masked(i != 0).default_value(value));
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            input
        }));
    }

    pub(super) fn owner_settings(&self, cx: &Cx) -> Div {
        let status = self.hub.data("Owner");
        let connected = status["password_set"].is_boolean();
        let local = self.desktop.embedded;
        let hint = if host::managed() {
            if local {
                "Local server · Active Mac profile"
            } else {
                "Remote server · Active Mac profile"
            }
        } else {
            "Sign out forgets the local credential and quits the app."
        };
        let server = if self.account.server.is_empty() {
            "Vesper"
        } else {
            &self.account.server
        };
        let mut connection = pref_group().child(
            pref_row()
                .child(hig::icon(Glyph::Network, BLUE, 17.))
                .child(setting(server, hint))
                .child(if connected {
                    pref_status("Connected", GREEN)
                } else {
                    pref_status("Checking connection", MUTED)
                })
                .when(!host::managed(), |r| {
                    if self.client.is_some() {
                        r.child(link("forget", "Sign out…", cx, |s, _, _| {
                            s.desktop.sign_out = true
                        }))
                    } else {
                        r.child(link("connect", "Connect…", cx, |s, _, _| {
                            s.account.showing = true
                        }))
                    }
                }),
        );
        for p in self.hub.rows("Profiles", "profiles") {
            connection = connection
                .child(rule())
                .child(pref_row().child(setting(field(p, "display_name"), string(p, "kind"))));
        }
        let body = pref_body().child(
            stack()
                .gap_3()
                .child(pref_header("Connected server").child(link(
                    "refresh-owner",
                    "Refresh",
                    cx,
                    Self::refresh_hub,
                )))
                .child(connection),
        );
        let mut section = stack().gap_3().child(pref_header("Owner sign-in"));
        let (Some(change), Some(inputs)) = (
            status["password_set"].as_bool(),
            self.hub.tools.prefs.personal.fields.as_ref(),
        ) else {
            return body.child(section.child(muted("Connect to Vesper to check owner sign-in.")));
        };
        let title = if change {
            "Change owner credentials"
        } else {
            "Set owner credentials"
        };
        let mut form = pref_group()
            .child(
                pref_row()
                    .child(hig::icon(Glyph::KeyRound, BLUE, 17.))
                    .child(setting(
                        title,
                        "Used when signing in from a browser or another device.",
                    ))
                    .child(if change {
                        pref_status("Password set", GREEN)
                    } else {
                        pref_status("No password set", GOLD)
                    }),
            )
            .child(rule());
        let [login, password, confirm] = inputs.each_ref().map(|e| e.read(cx).value());
        let error = owner_credentials(&login, &password, Some(&confirm)).err();
        let busy = self.saving_setting("Owner");
        let mut fields = stack().gap_4().px_5().py_5();
        for (name, input) in ["Username", "New password", "Confirm password"]
            .into_iter()
            .zip(inputs)
        {
            fields = fields.child(
                row()
                    .flex_wrap()
                    .child(label(name).when(self.roomy(cx), |d| d.w(px(240.))))
                    .child(
                        div()
                            .when(self.roomy(cx), |d| d.flex_1())
                            .when(!self.roomy(cx), |d| d.w_full())
                            .child(Input::new(input).aria_label(name).disabled(busy)),
                    ),
            );
        }
        let invalid = error.is_some();
        if let Some(e) = error.filter(|_| !confirm.is_empty()) {
            fields = fields.child(pref_hint(e, RED).when(self.roomy(cx), |d| d.ml(px(248.))));
        }
        form = form.child(fields).child(rule()).child(
            pref_row()
                .child(
                    pref_hint(
                        if change {
                            "Saving signs out other browsers."
                        } else {
                            "Use 8 to 256 characters for your password."
                        },
                        if change { GOLD } else { MUTED },
                    )
                    .flex_1(),
                )
                .child(
                    link("cancel-credentials", "Cancel", cx, Self::init_owner_fields)
                        .disabled(busy),
                )
                .child(
                    link(
                        "owner-credentials",
                        "Save credentials",
                        cx,
                        move |s, w, cx| {
                            let Some(inputs) = s.hub.tools.prefs.personal.fields.as_ref() else {
                                return;
                            };
                            let [login, password, confirm] =
                                inputs.each_ref().map(|e| e.read(cx).value());
                            let Ok(data) = owner_credentials(&login, &password, Some(&confirm))
                            else {
                                return;
                            };
                            s.init_owner_fields(w, cx);
                            let path = if change {
                                "auth/password"
                            } else {
                                "auth/setup"
                            };
                            s.hub_write(Method::POST, path.into(), Some(data), w, cx);
                        },
                    )
                    .primary()
                    .disabled(busy || invalid),
                ),
        );
        section = section.child(form);
        body.child(section)
    }

    fn pick_profile_photo(&mut self, w: &mut Window, cx: &mut Cx) {
        let epoch = self.account.epoch;
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose Photo".into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let Ok(Ok(Some(paths))) = dialog.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let Ok(Some(rx)) = this.update_in(cx, |s, _, cx| {
                if s.account.epoch != epoch || s.hub.busy {
                    return None;
                }
                let rx = s.client.as_ref()?.profile_photo(path);
                s.hub.tools.prefs.personal.upload_error = None;
                s.hub.busy = true;
                cx.notify();
                Some(rx)
            }) else {
                return;
            };
            let result = rx.recv().await.unwrap_or(Err("Upload interrupted"));
            let _ = this.update_in(cx, |s, w, cx| {
                if s.account.epoch != epoch {
                    return;
                }
                s.hub.busy = false;
                match result {
                    Ok(user) => {
                        s.hub.data.insert("Profile", user);
                        s.settings_loaded("Profile", w, cx);
                    }
                    Err(e) if s.hub.tools.prefs.page == "you" => {
                        s.hub.tools.prefs.personal.upload_error = Some(e.into())
                    }
                    Err(e) => s.hub.notice = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn profile_settings(&self, cx: &Cx) -> Div {
        let v = self.hub.data("Profile");
        if !v.is_object() {
            return card().child(muted("Loading profile…"));
        }
        let mut emails = lines(v, "emails");
        if emails.is_empty() && !field(v, "email").is_empty() {
            emails.push(string(v, "email"));
        }
        let path = avatar_path(v);
        let image = path
            .as_deref()
            .and_then(|p| self.media.picture(p).ok().flatten());
        let avatar = div()
            .size(px(74.))
            .rounded_full()
            .overflow_hidden()
            .bg(rgb(hig::SELECTED))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .when(image.is_none(), |d| {
                d.child(
                    label(string(v, "initials"))
                        .text_size(px(26.))
                        .text_color(rgb(BLUE)),
                )
            })
            .when_some(image, |d, i| {
                d.child(img(i).size_full().object_fit(ObjectFit::Cover))
            });
        let mut profile = pref_group().child(
            pref_row()
                .py_5()
                .gap_5()
                .child(avatar)
                .child(
                    stack()
                        .gap_1()
                        .flex_1()
                        .min_w(rems(10.))
                        .child(label(string(v, "name")).text_size(rems(1.25)))
                        .child(muted(string(v, "role_title"))),
                )
                .when(path.is_some(), |r| {
                    r.child(
                        link("remove-photo", "Remove photo…", cx, |s, _, cx| {
                            s.ask(
                                "Remove your profile photo?".into(),
                                Method::DELETE,
                                "me/avatar".into(),
                                None,
                                cx,
                            )
                        })
                        .text_color(rgb(RED)),
                    )
                })
                .child(
                    pref_button(link(
                        "upload-photo",
                        if path.is_some() {
                            "Change photo…"
                        } else {
                            "Upload photo…"
                        },
                        cx,
                        Self::pick_profile_photo,
                    ))
                    .tooltip("PNG, JPEG or WebP up to 1 MB."),
                ),
        );
        if let Some(error) = &self.hub.tools.prefs.personal.upload_error {
            profile=profile.child(rule()).child(pref_row().child(pref_hint(format!("Upload failed. {error} Your current photo is unchanged. Choose a PNG, JPEG or WebP up to 1 MB."),GOLD)));
        }
        let existing = emails.clone();
        let add = link("add-address", "+ Add address…", cx, move |s, w, cx| {
            let emails = existing.clone();
            s.form(
                "Add commit address",
                "Add address",
                vec![item("Email address", "")],
                w,
                cx,
                move |s, f, w, cx| {
                    let email = required(f["Email address"].trim())?;
                    if emails.iter().any(|e| e.eq_ignore_ascii_case(email)) {
                        return Err("This address is already on your profile.".into());
                    }
                    let mut emails = emails.clone();
                    emails.push(email.to_owned());
                    s.hub_write(
                        Method::PATCH,
                        "me".into(),
                        Some(json!({"emails":emails})),
                        w,
                        cx,
                    );
                    Ok(())
                },
            )
        });
        let mut addresses = pref_group().when(emails.is_empty(), |d| {
            d.child(pref_row().child(meta("Add an email address to use for new commits.")))
        });
        for (i, email) in emails.iter().enumerate() {
            let mut primary = emails.clone();
            let first = primary.remove(i);
            primary.insert(0, first);
            let mut remaining = emails.clone();
            remaining.remove(i);
            addresses = addresses.when(i > 0, |d| d.child(rule())).child(
                pref_row()
                    .child(hig::icon(Glyph::Mail, BLUE, 16.))
                    .child(setting(
                        email,
                        if i == 0 {
                            "Used for new commits"
                        } else {
                            "Also associated with this profile"
                        },
                    ))
                    .when(i == 0, |r| r.child(pref_status("Primary", GREEN)))
                    .when(i > 0, |r| {
                        r.child(pref_button(link(
                            ("primary", i),
                            "Make primary",
                            cx,
                            move |s, w, cx| {
                                s.hub_write(
                                    Method::PATCH,
                                    "me".into(),
                                    Some(json!({"emails":primary})),
                                    w,
                                    cx,
                                )
                            },
                        )))
                    })
                    .when(!remaining.is_empty(), |r| {
                        r.child(
                            link(("remove-email", i), "…", cx, move |s, _, cx| {
                                s.ask(
                                    "Remove this commit address?".into(),
                                    Method::PATCH,
                                    "me".into(),
                                    Some(json!({"emails":remaining})),
                                    cx,
                                )
                            })
                            .tooltip("Remove address…")
                            .accessibility_label(format!("Remove {email}")),
                        )
                    }),
            );
        }
        pref_body()
            .child(stack().gap_3().child(pref_header("Profile")).child(profile))
            .child(
                stack()
                    .gap_3()
                    .child(pref_header("Commit email addresses").child(add))
                    .child(addresses),
            )
            .child(
                stack().gap_3().child(pref_header("Personalization")).child(
                    pref_group().child(
                        Button::new("profile-memory")
                            .ghost()
                            .w_full()
                            .h_auto()
                            .p_0()
                            .accessibility_label("Memory")
                            .on_click(cx.listener(|s, _, w, cx| s.settings_page("memory", w, cx)))
                            .child(
                                pref_row()
                                    .w_full()
                                    .child(hig::icon(Glyph::Brain, BLUE, 17.))
                                    .child(setting(
                                        "Memory",
                                        "Choose what Vesper can recall and review saved memories.",
                                    ))
                                    .child(hig::icon(Glyph::ChevronRight, MUTED, 15.)),
                            ),
                    ),
                ),
            )
    }
    pub(super) fn edit_profile(&mut self, w: &mut Window, cx: &mut Cx) {
        let v = self.hub.data("Profile");
        if !v.is_object() {
            return;
        }
        let mut emails = lines(v, "emails");
        if emails.is_empty() && !field(v, "email").is_empty() {
            emails.push(string(v, "email"));
        }
        let name = string(v, "name");
        let role = string(v, "role_title");
        self.form(
            "Edit profile",
            "Save Profile",
            vec![
                item("Name", name.clone()),
                item("Role / title", role.clone()),
                item("Email addresses", emails.join(", ")),
            ],
            w,
            cx,
            |s, f, w, cx| {
                let mut body =
                    json!({"name":required(&f["Name"])?,"role_title":f["Role / title"].trim()});
                let addresses = parts(&f["Email addresses"]);
                if !addresses.is_empty() {
                    body["emails"] = json!(addresses)
                }
                s.hub_write(Method::PATCH, "me".into(), Some(body), w, cx);
                Ok(())
            },
        )
    }
}

#[cfg(test)]
#[test]
fn owner_preferences_validate_without_trimming_the_password() {
    let password = " a pass phrase ";
    let data = owner_credentials(" example ", password, None).unwrap();
    assert_eq!(data, json!({"login": "example", "password": password}));
    assert!(owner_credentials("example", password, Some("no match")).is_err());
    assert!(owner_credentials("example", "short", None).is_err());
    assert!(owner_credentials("invalid name", password, None).is_err());
}

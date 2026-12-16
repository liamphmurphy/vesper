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
        return Err("Passwords do not match.".into());
    }
    Ok(json!({"login":login,"password":password}))
}

impl Workspace {
    pub(super) fn owner_settings(&self, cx: &Cx) -> Div {
        let status = self.hub.data("Owner");
        let d = card().child(row().child(label("Owner sign-in").flex_1()).child(link(
            "refresh-owner",
            "Refresh",
            cx,
            Self::refresh_hub,
        )));
        let Some(change) = status["password_set"].as_bool() else {
            return d.child(muted("Connect to Vesper to check owner sign-in."));
        };
        let login = string(status, "login");
        let title = if change {
            "Change username and password"
        } else {
            "Set owner password"
        };
        d.child(setting(if status["claimed"] == true {"Claimed"} else {"Unclaimed"},
                if change {"Password is set"} else {"No password set"}))
            .when(!login.is_empty(), |d| d.child(setting("Username",login.clone())))
            .child(muted(if change {
                "Other browsers use these credentials at /sign-in. Changing them signs out those browsers."
            }else{
                "Set a username and password to sign in from another browser or device."
            }))
            .child(link("owner-credentials", title, cx, move |s,w,cx| {
                let mut fields = vec![Field("Username", login.clone(), 1), Field("Password", String::new(), 0)];
                if change {
                    fields.push(Field("Confirm password", String::new(), 0));
                }
                s.form(title, "Save", fields, w, cx, move |s,f,w,cx| {
                    let data = owner_credentials(&f["Username"], &f["Password"], change.then(|| f["Confirm password"].as_str()))?;
                    let path = if change {"auth/password"} else {"auth/setup"};
                    s.hub_write(Method::POST, path.into(), Some(data), w, cx);
                    Ok(())
                })
            }))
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
            .size(px(56.))
            .rounded_full()
            .overflow_hidden()
            .bg(rgb(hig::SELECTED))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .when(image.is_none(), |d| d.child(label(string(v, "initials"))))
            .when_some(image, |d, i| {
                d.child(img(i).size_full().object_fit(ObjectFit::Cover))
            });
        let mut profile = card()
            .child(
                row()
                    .child(avatar)
                    .child(setting(field(v, "name"), string(v, "role_title"))),
            )
            .child(
                row()
                    .flex_wrap()
                    .child(link(
                        "upload-photo",
                        if path.is_some() {
                            "Change Photo…"
                        } else {
                            "Upload Photo…"
                        },
                        cx,
                        Self::pick_profile_photo,
                    ))
                    .when(path.is_some(), |r| {
                        r.child(link("remove-photo", "Remove Photo…", cx, |s, _, cx| {
                            s.ask(
                                "Remove your profile photo?".into(),
                                Method::DELETE,
                                "me/avatar".into(),
                                None,
                                cx,
                            )
                        }))
                    })
                    .child(muted("PNG, JPEG or WebP up to 1 MB.")),
            )
            .child(label("Email addresses").mt_3())
            .child(muted(
                "The first address is your default Git commit author.",
            ));
        for (i, email) in emails.iter().enumerate() {
            let mut primary = emails.clone();
            let first = primary.remove(i);
            primary.insert(0, first);
            let mut remaining = emails.clone();
            remaining.remove(i);
            profile = profile.child(
                row()
                    .flex_wrap()
                    .child(div().flex_1().child(email.clone()))
                    .when(i == 0, |r| r.child(chip("Primary", GREEN)))
                    .when(i > 0, |r| {
                        r.child(link(("primary", i), "Make Primary", cx, move |s, w, cx| {
                            s.hub_write(
                                Method::PATCH,
                                "me".into(),
                                Some(json!({"emails":primary})),
                                w,
                                cx,
                            )
                        }))
                    })
                    .when(!remaining.is_empty(), |r| {
                        r.child(link(
                            ("remove-email", i),
                            "Remove…",
                            cx,
                            move |s, _, cx| {
                                s.ask(
                                    "Remove this commit address?".into(),
                                    Method::PATCH,
                                    "me".into(),
                                    Some(json!({"emails":remaining})),
                                    cx,
                                )
                            },
                        ))
                    }),
            );
        }
        let name = string(v, "name");
        let role = string(v, "role_title");
        profile.child(row().flex_wrap().child(link("edit-profile","Edit profile",cx,move|s,w,cx|{
            s.form("Edit profile","Save Profile",vec![item("Name",name.clone()),item("Role / title",role.clone()),item("Email addresses",emails.join(", "))],w,cx,|s,f,w,cx|{
                let mut body=json!({"name":required(&f["Name"])?,"role_title":f["Role / title"].trim()});
                let addresses=parts(&f["Email addresses"]);
                if !addresses.is_empty(){body["emails"]=json!(addresses)}
                s.hub_write(Method::PATCH,"me".into(),Some(body),w,cx);
                Ok(())
            })
        })).child(link("profile-memory","Open Memory",cx,|s,w,cx|s.settings_page("memory",w,cx))))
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

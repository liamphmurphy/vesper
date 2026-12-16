use super::*;

fn addresses(v: &Value) -> Vec<String> {
    let mut emails = lines(v, "emails");
    if emails.is_empty() && !field(v, "email").is_empty() {
        emails.push(string(v, "email"));
    }
    emails
}

fn ordered_emails<'a>(primary: &'a str, others: &'a str) -> Result<Vec<&'a str>, String> {
    let mut result = vec![required(primary)?];
    for email in parts(others) {
        if !result.iter().any(|v| v.eq_ignore_ascii_case(email)) {
            result.push(email);
        }
    }
    Ok(result)
}

impl Workspace {
    pub(super) fn profile_settings(&self, cx: &Cx) -> Div {
        let v = self.hub.data("Profile").clone();
        if v.is_null() {
            return card()
                .child(muted(if self.hub.pending.contains_key("Profile") {
                    "Loading profile…"
                } else {
                    "Couldn’t load profile"
                }))
                .child(link("reload-profile", "Retry", cx, |s, w, cx| {
                    s.refresh_hub(w, cx)
                }));
        }
        let emails = addresses(&v);
        let existing = v["avatar_url"].is_string();
        let mut pane = card()
            .child(
                row()
                    .gap_3()
                    .child(self.account.portrait(56.))
                    .child(setting(field(&v, "name"), string(&v, "role_title"))),
            )
            .child(
                row()
                    .flex_wrap()
                    .child(
                        link(
                            "upload-photo",
                            if existing {
                                "Change Photo…"
                            } else {
                                "Upload Photo…"
                            },
                            cx,
                            Self::pick_photo,
                        )
                        .disabled(self.hub.busy),
                    )
                    .when(existing, |d| {
                        d.child(
                            link("remove-photo", "Remove Photo…", cx, |s, _, cx| {
                                s.ask(
                                    "Remove your profile photo?".into(),
                                    Method::DELETE,
                                    "me/avatar".into(),
                                    None,
                                    cx,
                                )
                            })
                            .disabled(self.hub.busy),
                        )
                    }),
            )
            .child(muted(
                "PNG, JPEG or WebP · up to 1 MB and 2048 × 2048 pixels",
            ))
            .child(setting(
                "Email addresses",
                "The primary address is the default Git commit author.",
            ));
        for (i, addr) in emails.iter().enumerate() {
            let mut primary = emails.clone();
            primary[..=i].rotate_right(1);
            let mut without = emails.clone();
            without.remove(i);
            pane = pane.child(
                row()
                    .flex_wrap()
                    .child(label(addr.clone()).flex_1())
                    .when(i == 0, |d| d.child(chip("Primary", MUTED)))
                    .when(i > 0, |d| {
                        d.child(link(("primary", i), "Make Primary", cx, move |s, w, cx| {
                            s.hub_write(
                                Method::PATCH,
                                "me".into(),
                                Some(json!({"emails":primary})),
                                w,
                                cx,
                            )
                        }))
                    })
                    .when(emails.len() > 1, |d| {
                        d.child(link(
                            ("remove-email", i),
                            "Remove…",
                            cx,
                            move |s, _, cx| {
                                s.ask(
                                    "Remove this email address?".into(),
                                    Method::PATCH,
                                    "me".into(),
                                    Some(json!({"emails":without})),
                                    cx,
                                )
                            },
                        ))
                    }),
            );
        }
        stack()
            .gap_3()
            .child(pane.child(link(
                "edit-profile",
                "Edit profile and emails…",
                cx,
                move |s, w, cx| {
                    s.form(
                        "Edit profile",
                        "Save Profile",
                        vec![
                            item("Name", field(&v, "name")),
                            item("Role", field(&v, "role_title")),
                            item("Primary email", emails.first().cloned().unwrap_or_default()),
                            item(
                                "Additional emails",
                                emails
                                    .iter()
                                    .skip(1)
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(", "),
                            ),
                        ],
                        w,
                        cx,
                        |s, f, w, cx| {
                            s.hub_write(Method::PATCH,"me".into(),Some(json!({
                    "name":required(&f["Name"])?,"role_title":f["Role"].trim(),
                    "emails":ordered_emails(&f["Primary email"],&f["Additional emails"])?
                })),w,cx);
                            Ok(())
                        },
                    )
                },
            )))
            .child(
                card()
                    .child(setting(
                        "Memory",
                        "View, add, edit, import or export saved memories.",
                    ))
                    .child(link("profile-memory", "Open Memory", cx, |s, w, cx| {
                        s.settings_page("memory", w, cx)
                    })),
            )
    }

    fn pick_photo(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let epoch = self.account.epoch;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose Photo".into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picker.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            if this
                .update_in(cx, |s, _, cx| {
                    if s.account.epoch != epoch
                        || s.hub.busy
                        || s.route() != Some(Route::Settings)
                        || s.hub.tools.prefs.page != "you"
                    {
                        return false;
                    }
                    s.hub.busy = true;
                    s.hub.notice = Some("Uploading photo…".into());
                    cx.notify();
                    true
                })
                .ok()
                != Some(true)
            {
                return;
            }
            let result = client
                .upload_photo(path)
                .recv()
                .await
                .unwrap_or(Err("Upload interrupted"));
            let _ = this.update_in(cx, |s, w, cx| {
                if s.account.epoch != epoch {
                    return;
                }
                s.hub.busy = false;
                let notice = match result {
                    Ok(me) => {
                        s.apply_profile(&me, true, w, cx);
                        s.hub.pending.remove("Profile");
                        s.hub.data.insert("Profile", me);
                        "Photo updated"
                    }
                    Err(e) => e,
                };
                if s.route() == Some(Route::Settings) {
                    s.hub.notice = Some(notice.into())
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_editor_preserves_primary_and_deduplicates() {
        assert_eq!(
            addresses(&json!({"email":"a@example.org"})),
            ["a@example.org"]
        );
        assert_eq!(
            ordered_emails("a@example.org", "A@example.org, b@example.org").unwrap(),
            ["a@example.org", "b@example.org"]
        );
        assert!(ordered_emails("", "a@example.org").is_err());
    }
}

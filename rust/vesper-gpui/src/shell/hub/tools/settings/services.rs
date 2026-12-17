use super::*;

// New mailboxes start paused in dry run. Carry over scope on edits, never a saved secret.
fn mailbox(a: &Value) -> Value {
    let mut data = json!({"enabled":a["enabled"]==true,"dry_run":a["dry_run"]!=false});
    for k in [
        "email",
        "imap_host",
        "triage_policy",
        "imap_port",
        "carddav_url",
        "default_folder",
        "allowed_folders",
        "pinned_model",
        "poll_interval_seconds",
    ] {
        if !a[k].is_null() {
            data[k] = a[k].clone()
        }
    }
    data
}

impl Workspace {
    pub(super) fn configure_mailbox(&mut self, a: Value, w: &mut Window, cx: &mut Cx) {
        self.form(
            "Mail Butler",
            "Save",
            vec![
                item("Email", field(&a, "email")),
                Field("App password", String::new(), 0),
                item("IMAP host", field(&a, "imap_host")),
                area("Triage policy", field(&a, "triage_policy")),
            ],
            w,
            cx,
            move |s, f, w, cx| {
                let mut data = mailbox(&a);
                data["email"] = json!(required(&f["Email"])?);
                data["imap_host"] = json!(f["IMAP host"]);
                data["triage_policy"] = json!(f["Triage policy"]);
                if !f["App password"].is_empty() {
                    data["password"] = json!(f["App password"])
                }
                let (method, path) = if a.is_null() {
                    required(&f["App password"])?;
                    if !f["IMAP host"].is_empty() {
                        data["provider"] = json!("imap");
                    }
                    (Method::POST, "mail/accounts".to_owned())
                } else {
                    let id = field(&a, "id");
                    if !valid(id) {
                        return Err("Mailbox is no longer available.".into());
                    }
                    (Method::PATCH, format!("mail/accounts/{id}"))
                };
                s.hub_write(method, path, Some(data), w, cx);
                Ok(())
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mailbox_edits_keep_scope_without_copying_credentials_or_read_only_fields() {
        let a = json!({"email":"person@example.org","enabled":true,"allowed_folders":["INBOX"],"password":"ignored","pending_triage_count":5});
        assert_eq!(
            mailbox(&a),
            json!({"email":"person@example.org","enabled":true,"dry_run":true,"allowed_folders":["INBOX"]})
        );
        assert_eq!(
            mailbox(&Value::Null),
            json!({"enabled":false,"dry_run":true})
        );
    }
}

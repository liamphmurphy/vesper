use super::*;

fn selectable(file: &Value) -> bool {
    let p = field(file, "path");
    // The checkout endpoint accepts Git pathspecs. Never submit a pattern or
    // infer a full-tree restore from an empty list.
    !p.is_empty()
        && !p.split('/').any(|part| matches!(part, "" | "." | ".."))
        && !p.starts_with([':', '"', '/'])
        && !p.contains(['\n', '\r', '\t', '*', '?', '[', '\\'])
        && file["conflicted"] != true
}
impl Workspace {
    pub(super) fn checkpoints(&mut self, i: usize, w: &mut Window, cx: &mut Cx) {
        let Some(chat) = self.pages[i].existing.clone() else {
            return;
        };
        self.show_sheet(
            Sheet::new("Restore checkpoint", "Loading pre-turn snapshots…"),
            w,
            cx,
        );
        self.sheet_request(
            Method::GET,
            format!("/api/v1/chats/{chat}/checkpoints"),
            None,
            w,
            cx,
            move |s, v, w, cx| {
                let list: Vec<_> = array(&v, "checkpoints")
                    .iter()
                    .filter(|c| valid(field(c, "id")))
                    .map(|c| {
                        (
                            string(c, "id"),
                            format!(
                                "Turn {} · {} · {}{}",
                                c["turn_index"],
                                field(c, "kind").replace('_', " "),
                                field(c, "created_at"),
                                if c["rolled_back_at"].is_string() {
                                    " · restored"
                                } else {
                                    ""
                                }
                            ),
                        )
                    })
                    .collect();
                let sh = if list.is_empty() {
                    Sheet::new(
                        "No checkpoints",
                        "This conversation has no pre-turn snapshots.",
                    )
                } else {
                    Sheet::new(
                        "Restore checkpoint",
                        "Preview changes before restoring files.",
                    )
                    .choices("Snapshot", list, vec![], false)
                    .action("Preview", move |s, f, w, cx| {
                        let id = required(&f[0])?.to_owned();
                        s.sheet_request(
                            Method::GET,
                            format!("/api/v1/checkpoints/{id}/preview"),
                            None,
                            w,
                            cx,
                            move |s, v, w, cx| s.rollback_preview(i, id, v, w, cx),
                        );
                        Ok(())
                    })
                };
                s.show_sheet(sh, w, cx)
            },
        )
    }
    pub(super) fn rollback_preview(
        &mut self,
        i: usize,
        id: String,
        v: Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let cp = &v["checkpoint"];
        let folder = cp["kind"] == "folder_snapshot";
        let files = array(&v, "files");
        let options = files
            .iter()
            .filter(|f| selectable(f))
            .map(|f| {
                (
                    string(f, "path"),
                    format!("{}  {}", field(f, "status"), field(f, "path")),
                )
            })
            .collect::<Vec<_>>();
        let text = if folder {
            "This snapshot restores the entire folder. Local changes can be overwritten."
        } else if cp["kind"] != "git_tree" {
            "This snapshot has no restorable workspace files."
        } else if files.is_empty() {
            "No changed files."
        } else {
            "Selected paths will replace your local changes. Conflicts and ambiguous paths are excluded."
        };
        let patch = string(&v, "patch");
        let mut sh = Sheet::new(
            format!("Before turn {}", cp["turn_index"]),
            format!("{text}\n\n{patch}"),
        );
        let allowed = folder || (!options.is_empty() && cp["kind"] == "git_tree");
        if allowed {
            if folder {
                sh = sh.choices(
                    "Confirm scope",
                    vec![("all".into(), "Replace the entire folder".into())],
                    vec![],
                    true,
                )
            } else {
                sh = sh.choices("Files to restore", options, vec![], true)
            }
            sh = sh.action(
                if folder {
                    "Restore folder"
                } else {
                    "Restore selected files"
                },
                move |s, f, w, cx| {
                    let selected: Vec<String> = f[0].lines().map(str::to_string).collect();
                    if selected.is_empty() {
                        return Err("Confirm the scope before restoring.".into());
                    }
                    let id = id.clone();
                    let review = v.clone();
                    s.sheet_request(
                        Method::GET,
                        format!("/api/v1/checkpoints/{id}/preview"),
                        None,
                        w,
                        cx,
                        move |s, current, w, cx| {
                            if current != review {
                                s.rollback_preview(i, id, current, w, cx);
                                s.sheet_error("The preview changed. Review the new selection.", cx);
                                return;
                            }
                            let body = if folder {
                                json!({})
                            } else {
                                json!({"selected_files":selected})
                            };
                            s.sheet_request(
                                Method::POST,
                                format!("/api/v1/checkpoints/{id}/rollback"),
                                Some(body),
                                w,
                                cx,
                                move |s, _, w, cx| {
                                    s.close_sheet(cx);
                                    s.pages[i].notice = Some("Restored the checkpoint.".into());
                                    s.refresh_inspector(i, w, cx)
                                },
                            )
                        },
                    );
                    Ok(())
                },
            )
        }
        if !patch.is_empty() {
            sh = sh.action("Export .patch…", move |s, _, w, cx| {
                s.export_artwork("changes.patch".into(), patch.as_bytes().to_vec(), w, cx);
                Ok(())
            })
        }
        self.show_sheet(sh, w, cx)
    }
}
#[core::prelude::v1::test]
fn checkpoint_choices_are_literal_paths() {
    for path in ["", "*.rs", ":(glob)src/**", "src/a\nb", ".", "foo[12]"] {
        assert!(!selectable(&json!({"path":path})))
    }
    assert!(selectable(&json!({"path":"src/my file.rs"})));
}

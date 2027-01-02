use super::*;
const SYNC: &str = "/api/v1/knowledge/folder-syncs";
const JOBS: &str = "/api/v1/knowledge/imports";
impl Workspace {
    pub(super) fn document_upload(
        &mut self,
        path: String,
        file: &str,
        w: &mut Window,
        cx: &mut Cx,
        then: impl FnOnce(&mut Workspace, Value, &mut Window, &mut Cx) + 'static,
    ) -> Result<(), String> {
        let file = std::path::PathBuf::from(required(file)?);
        if !file.is_absolute() {
            return Err("Enter an absolute path.".into());
        }
        let client = self.client.as_ref().ok_or("Sign in first.")?;
        let sh = self
            .hub
            .tools
            .sheet
            .as_mut()
            .ok_or("Open the upload dialog.")?;
        let token = sh.token.clone();
        sh.busy = true;
        let rx = client.document_upload(path, file);
        cx.spawn_in(w, async move |this, cx| {
            let result = rx.recv().await.unwrap_or(Err("Session ended"));
            let _ = this.update_in(cx, |s, w, cx| {
                if let Some(sh) = s
                    .hub
                    .tools
                    .sheet
                    .as_mut()
                    .filter(|sh| Rc::ptr_eq(&sh.token, &token))
                {
                    sh.busy = false;
                    match result {
                        Ok(v) => then(s, v, w, cx),
                        Err(e) => s.sheet_error(e, cx),
                    }
                }
            });
        })
        .detach();
        Ok(())
    }
    pub(in crate::shell) fn folder_bindings(&mut self, w: &mut Window, cx: &mut Cx) {
        self.inspect_resource("Linked folders",SYNC.into(),w,cx,|s,v,w,cx|{
            let mut sh=Sheet::new("Linked folders","Link a local Markdown directory to Knowledge. Conflicts keep both copies by default.");
            let rows=array(&v,"syncs").to_vec();
            if !rows.is_empty(){
                let options=rows.iter().map(|v|(string(v,"id"),format!("{} · {} · {}",field(v,"local_path"),field(v,"knowledge_prefix"),if v["enabled"]==true{"Active"}else{"Paused"}))).collect();
                sh=sh.choices("Connections",options,vec![],false).action("Manage…",move|s,f,w,cx|{
                    let item=rows.iter().find(|v|v["id"]==f[0]).ok_or("Choose a connection.")?;
                    s.manage_binding(item.clone(),w,cx);Ok(())
                });
            }
            s.show_sheet(sh.action("Connect…",|s,_,w,cx|{s.manage_binding(Value::Null,w,cx);Ok(())}),w,cx)
        })
    }
    fn manage_binding(&mut self, v: Value, w: &mut Window, cx: &mut Cx) {
        let id = string(&v, "id");
        let new = id.is_empty();
        let active = new || v["enabled"] == true;
        let mut sh = Sheet::new(
            "Folder sync",
            if new {
                "The Mac helper will watch this folder."
            } else {
                field(&v, "local_path")
            },
        )
        .line("Knowledge folder", field(&v, "knowledge_prefix"), w, cx)
        .choices(
            "Direction",
            vec![
                ("bidirectional".into(), "Bidirectional".into()),
                ("pull_only".into(), "Pull only".into()),
                ("push_only".into(), "Push only".into()),
            ],
            vec![if new {
                "bidirectional".into()
            } else {
                field(&v, "direction").into()
            }],
            false,
        )
        .choices(
            "Conflict policy",
            vec![
                ("keep_both".into(), "Keep both".into()),
                ("local_wins".into(), "Local wins".into()),
                ("vesper_wins".into(), "Vesper wins".into()),
            ],
            vec![if new {
                "keep_both".into()
            } else {
                field(&v, "conflict_policy").into()
            }],
            false,
        );
        if new {
            sh = sh.path("Local folder", false, true, w, cx)
        } else {
            let path = format!("{SYNC}/{id}");
            let pause = path.clone();
            let run = path.clone();
            let conflicts = path.clone();
            sh = sh
                .action(
                    if active { "Pause" } else { "Resume" },
                    move |s, _, w, cx| {
                        s.sheet_request(
                            Method::PATCH,
                            pause.clone(),
                            Some(json!({"enabled":!active})),
                            w,
                            cx,
                            |s, _, w, cx| s.folder_bindings(w, cx),
                        );
                        Ok(())
                    },
                )
                .action("Sync now", move |s, _, w, cx| {
                    s.sheet_request(
                        Method::POST,
                        format!("{run}/sync"),
                        None,
                        w,
                        cx,
                        |s, _, w, cx| s.folder_bindings(w, cx),
                    );
                    Ok(())
                })
                .action("Conflicts…", move |s, _, w, cx| {
                    s.sheet_request(
                        Method::GET,
                        format!("{conflicts}/conflicts?status=open"),
                        None,
                        w,
                        cx,
                        |s, v, w, cx| {
                            let opts: Vec<_> = array(&v, "conflicts")
                                .iter()
                                .map(|c| {
                                    (
                                        string(c, "id"),
                                        format!(
                                            "{} · {}",
                                            field(c, "rel_path"),
                                            field(c, "conflict_path")
                                        ),
                                    )
                                })
                                .collect();
                            if opts.is_empty() {
                                return s.result_sheet("Conflicts", "No open conflicts.", w, cx);
                            }
                            let sh = Sheet::new(
                                "Resolve conflict",
                                "Choose which version to keep for the selected file.",
                            )
                            .choices("File", opts, vec![], false)
                            .pick("Resolution", &["use_local", "use_vesper", "dismiss"], "")
                            .action(
                                "Resolve selected",
                                |s, f, w, cx| {
                                    let id = required(&f[0])?;
                                    s.sheet_request(
                                        Method::POST,
                                        format!("{SYNC}/conflicts/{id}/resolve"),
                                        Some(json!({"resolution":required(&f[1])?})),
                                        w,
                                        cx,
                                        |s, _, w, cx| s.folder_bindings(w, cx),
                                    );
                                    Ok(())
                                },
                            );
                            s.show_sheet(sh, w, cx)
                        },
                    );
                    Ok(())
                })
                .action("Unlink…", move |s, _, w, cx| {
                    let path = path.clone();
                    s.show_sheet(
                        Sheet::new("Unlink this folder?", "Local files will stay on disk.").action(
                            "Unlink",
                            move |s, _, w, cx| {
                                s.sheet_request(
                                    Method::DELETE,
                                    path.clone(),
                                    None,
                                    w,
                                    cx,
                                    |s, _, w, cx| s.folder_bindings(w, cx),
                                );
                                Ok(())
                            },
                        ),
                        w,
                        cx,
                    );
                    Ok(())
                });
        }
        self.show_sheet(
            sh.action(
                if new { "Connect" } else { "Save settings" },
                move |s, f, w, cx| {
                    let mut data =
                        json!({"knowledge_prefix":f[0],"direction":f[1],"conflict_policy":f[2]});
                    let (m, path) = if new {
                        data["local_path"] = json!(required(&f[3])?);
                        (Method::POST, SYNC.into())
                    } else {
                        (Method::PATCH, format!("{SYNC}/{id}"))
                    };
                    s.sheet_request(m, path, Some(data), w, cx, |s, _, w, cx| {
                        s.folder_bindings(w, cx)
                    });
                    Ok(())
                },
            ),
            w,
            cx,
        )
    }
    pub(in crate::shell) fn vault_jobs(&mut self, w: &mut Window, cx: &mut Cx) {
        self.inspect_resource("Vault imports", JOBS.into(), w, cx, |s, v, w, cx| {
            let mut sh = Sheet::new(
                "Vault imports",
                "Upload a ZIP to inspect its plan. Nothing is imported until you confirm.",
            )
            .path("ZIP archive", true, false, w, cx)
            .line("Destination folder", "", w, cx)
            .action("Preview ZIP", |s, f, w, cx| {
                let folder =
                    url::form_urlencoded::byte_serialize(f[1].as_bytes()).collect::<String>();
                s.document_upload(
                    format!("knowledge/imports?folder={folder}"),
                    &f[0],
                    w,
                    cx,
                    |s, v, w, cx| s.vault_job(v, w, cx),
                )
            });
            let jobs = array(&v, "imports");
            if !jobs.is_empty() {
                sh = sh
                    .choices(
                        "Previous imports",
                        jobs.iter()
                            .map(|j| {
                                (
                                    string(j, "id"),
                                    format!(
                                        "{} · {} · {}",
                                        field(j, "folder"),
                                        field(j, "state"),
                                        field(j, "created_at")
                                    ),
                                )
                            })
                            .collect(),
                        vec![],
                        false,
                    )
                    .action("Inspect job", |s, f, w, cx| {
                        let id = required(&f[2])?;
                        s.sheet_request(
                            Method::GET,
                            format!("{JOBS}/{id}"),
                            None,
                            w,
                            cx,
                            Self::vault_job,
                        );
                        Ok(())
                    })
            }
            s.show_sheet(sh, w, cx)
        })
    }
    fn vault_job(&mut self, v: Value, w: &mut Window, cx: &mut Cx) {
        let id = string(&v, "id");
        let state = field(&v, "state");
        let mut sh = Sheet::new(
            format!("Vault · {state}"),
            format!(
                "{} · {} files processed. {}",
                field(&v, "folder"),
                v["files_done"],
                field(&v, "error")
            ),
        );
        for (key, label) in [
            ("plan", "Preview · files and conflicts"),
            ("report", "Import results"),
        ] {
            if v[key].is_object() {
                sh = sh.area(
                    label,
                    serde_json::to_string_pretty(&v[key]).unwrap_or_default(),
                    w,
                    cx,
                )
            }
        }
        if state == "preview" {
            let id = id.clone();
            sh = sh
                .pick("Existing pages", &["skip", "replace", "keep_both"], "skip")
                .action("Confirm import", move |s, f, w, cx| {
                    s.sheet_request(
                        Method::POST,
                        format!("{JOBS}/{id}/confirm"),
                        Some(json!({"policy":f.last()})),
                        w,
                        cx,
                        Self::vault_job,
                    );
                    Ok(())
                })
        }
        if matches!(state, "queued" | "preview") {
            let id = id.clone();
            sh = sh.action("Cancel import", move |s, _, w, cx| {
                s.sheet_request(
                    Method::POST,
                    format!("{JOBS}/{id}/cancel"),
                    None,
                    w,
                    cx,
                    |s, _, w, cx| s.vault_jobs(w, cx),
                );
                Ok(())
            })
        }
        if matches!(state, "done" | "completed" | "committed") {
            let id = id.clone();
            sh = sh.action("Undo…", move |s, _, w, cx| {
                let id = id.clone();
                s.show_sheet(
                    Sheet::new(
                        "Undo import?",
                        "Only changes from this job will be considered.",
                    )
                    .action("Undo this job", move |s, _, w, cx| {
                        s.sheet_request(
                            Method::POST,
                            format!("{JOBS}/{id}/undo"),
                            None,
                            w,
                            cx,
                            |s, _, w, cx| {
                                s.sync_knowledge(w, cx);
                                s.vault_jobs(w, cx)
                            },
                        );
                        Ok(())
                    }),
                    w,
                    cx,
                );
                Ok(())
            })
        }
        self.show_sheet(
            sh.action("Refresh", move |s, _, w, cx| {
                s.sheet_request(
                    Method::GET,
                    format!("{JOBS}/{id}"),
                    None,
                    w,
                    cx,
                    Self::vault_job,
                );
                Ok(())
            }),
            w,
            cx,
        )
    }
}

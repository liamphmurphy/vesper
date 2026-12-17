use super::*;
use std::path::PathBuf;

impl Workspace {
    pub(super) fn project_picker(&mut self, w: &mut Window, cx: &mut Cx) {
        let epoch = self.account.epoch;
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import documents".into()),
        });
        cx.spawn_in(w, async move |weak, cx| {
            if let Ok(Ok(Some(paths))) = pick.await {
                let _ = weak.update_in(cx, |s, w, cx| {
                    if epoch == s.account.epoch
                        && s.route() == Some(Route::Library)
                        && s.hub.library.projects
                    {
                        s.import_project_docs(paths, w, cx)
                    }
                });
            }
        })
        .detach()
    }
    pub(super) fn import_project_docs(&mut self, paths: Vec<PathBuf>, w: &mut Window, cx: &mut Cx) {
        if self.hub.busy || paths.is_empty() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let epoch = self.account.epoch;
        let kind = self.hub.library.kind;
        self.hub.busy = true;
        cx.spawn_in(w, async move |weak, cx| {
            let mut uploaded = 0;
            let mut error = None;
            for path in paths {
                if !weak
                    .update(cx, |s, _| epoch == s.account.epoch)
                    .unwrap_or(false)
                {
                    return;
                }
                match client.project_upload(path, kind).recv().await {
                    Ok(Ok(_)) => uploaded += 1,
                    Ok(Err(e)) => error = Some(e),
                    _ => error = Some("Upload interrupted."),
                }
            }
            let _ = weak.update_in(cx, |s, w, cx| {
                if epoch != s.account.epoch {
                    return;
                }
                s.hub.busy = false;
                if s.route() == Some(Route::Library) && s.hub.library.projects {
                    s.library_load(false, w, cx)
                }
                s.hub.notice = Some(format!("{uploaded} imported. {}", error.unwrap_or("")));
                cx.notify()
            });
        })
        .detach()
    }

    // Defer the irreversible request, as Swift's undoableRemove did. The task
    // belongs to the library and is cancelled on Undo or account replacement.
    pub(in crate::shell::hub) fn schedule_removal(
        &mut self,
        moments: bool,
        body: Option<Value>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(data) = body else { return };
        let ids: Vec<_> = array(&data, "ids")
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| valid(id))
            .map(str::to_owned)
            .collect();
        if ids.is_empty() || ids.len() > 500 || self.hub.library.removal.is_some() {
            return;
        }
        let epoch = self.account.epoch;
        let generation = self.hub.library.generation;
        self.hub.library.close_detail();
        self.hub.library.removal = Some(cx.spawn_in(w, async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(8))
                .await;
            if !weak
                .update(cx, |s, cx| {
                    if epoch != s.account.epoch {
                        return false;
                    }
                    if let Some(t) = s.hub.library.removal.take() {
                        t.detach()
                    }
                    s.hub.notice = Some("Removing selection…".into());
                    cx.notify();
                    true
                })
                .unwrap_or(false)
            {
                return;
            }
            let mut failed = vec![];
            if moments {
                for id in &ids {
                    if !weak
                        .update(cx, |s, _| s.account.epoch == epoch)
                        .unwrap_or(false)
                    {
                        return;
                    }
                    if !matches!(
                        client
                            .request(
                                Method::DELETE,
                                format!("/api/v1/memories/{id}?scope=all"),
                                None
                            )
                            .recv()
                            .await,
                        Ok(Ok(_))
                    ) {
                        failed.push(id.clone())
                    }
                }
            } else if !matches!(
                client
                    .request(
                        Method::POST,
                        "/api/v1/library/bulk-delete".into(),
                        Some(json!({"ids":ids}))
                    )
                    .recv()
                    .await,
                Ok(Ok(_))
            ) {
                failed = ids.clone()
            }
            let _ = weak.update_in(cx, |s, _, cx| {
                if s.account.epoch != epoch {
                    return;
                }
                let l = &mut s.hub.library;
                if generation == l.generation {
                    let removed: HashSet<_> = ids
                        .iter()
                        .filter(|id| !failed.contains(id))
                        .map(String::as_str)
                        .collect();
                    l.items.retain(|i| !removed.contains(field(i, "id")));
                    l.offset = l.offset.saturating_sub(removed.len());
                    l.selected.clear();
                    l.selected.selected = failed.clone();
                    l.selecting = !failed.is_empty();
                    l.refilter(cx);
                }
                s.hub.notice = Some(format!(
                    "{} removed · {} failed",
                    ids.len() - failed.len(),
                    failed.len()
                ));
                cx.notify()
            });
        }));
        cx.notify()
    }

    pub(super) fn quick_look_selected(&mut self, w: &mut Window, cx: &mut Cx) {
        #[cfg(target_os = "macos")]
        {
            use base64::{Engine as _, engine::general_purpose::STANDARD};
            let Some(client) = self.client.clone() else {
                return;
            };
            let files: Vec<_> = self
                .hub
                .library
                .selected_items()
                .iter()
                .map(|v| {
                    (
                        string(v, "id"),
                        knowledge::suggested_name(field(v, "filename")),
                    )
                })
                .collect();
            let epoch = self.account.epoch;
            self.hub.notice = Some("Preparing Quick Look…".into());
            cx.spawn_in(w, async move |weak, cx| {
                let task = async {
                    let mut batch = vec![];
                    let mut total = 0;
                    for (id, name) in files {
                        if !valid(&id) || batch.len() >= 50 {
                            return Err("Choose up to 50 files.");
                        }
                        let bytes = client
                            .library_bytes(id)
                            .recv()
                            .await
                            .map_err(|_| "Preview interrupted")??;
                        total += bytes.len();
                        if total > 64 * 1024 * 1024 {
                            return Err("Choose less than 64 MB for Quick Look.");
                        }
                        batch.push(json!({"name":name,"data":STANDARD.encode(bytes)}));
                    }
                    if !weak
                        .update(cx, |s, _| s.account.epoch == epoch)
                        .unwrap_or(false)
                    {
                        return Err("Preview cancelled.");
                    }
                    cx.background_executor()
                        .spawn(async move {
                            files::reader_mode(
                                json!(batch).to_string().into_bytes(),
                                "Quick Look".into(),
                                Some("--quick-look"),
                                0,
                            )
                        })
                        .await
                }
                .await;
                let _ = weak.update_in(cx, |s, _, cx| {
                    if s.account.epoch == epoch {
                        s.hub.notice = task.err().map(str::to_owned);
                        cx.notify()
                    }
                });
            })
            .detach()
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (w, cx);
    }
}

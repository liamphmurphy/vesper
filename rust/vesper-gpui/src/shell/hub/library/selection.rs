use super::*;
use std::path::{Path, PathBuf};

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
        self.with_selected_files("Preparing Quick Look…", quick_look, w, cx);
        #[cfg(not(target_os = "macos"))]
        let _ = (w, cx);
    }

    /// Stands in for dragging the selection to Finder, which needs a native drag source.
    pub(super) fn save_selected_copies(&mut self, w: &mut Window, cx: &mut Cx) {
        let epoch = self.account.epoch;
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Save copies here".into()),
        });
        cx.spawn_in(w, async move |weak, cx| {
            let Ok(Ok(Some(mut dirs))) = pick.await else {
                return;
            };
            let Some(dir) = dirs.pop() else { return };
            let _ = weak.update_in(cx, |s, w, cx| {
                if s.account.epoch == epoch && s.hub.library.selecting {
                    s.with_selected_files(
                        "Saving copies…",
                        move |files| save_copies(&dir, files),
                        w,
                        cx,
                    )
                }
            });
        })
        .detach()
    }

    /// Downloads the selection within the bounds Quick Look always had, then
    /// hands it to `then` off the main thread. `then` returns the notice to show.
    fn with_selected_files(
        &mut self,
        notice: &'static str,
        then: impl FnOnce(Vec<(String, Vec<u8>)>) -> Result<Option<String>, &'static str>
        + Send
        + 'static,
        w: &mut Window,
        cx: &mut Cx,
    ) {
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
        self.hub.notice = Some(notice.into());
        cx.notify();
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
                        .map_err(|_| "Download interrupted.")??;
                    total += bytes.len();
                    if total > 64 * 1024 * 1024 {
                        return Err("Choose less than 64 MB at a time.");
                    }
                    batch.push((name, bytes));
                }
                if !weak
                    .update(cx, |s, _| s.account.epoch == epoch)
                    .unwrap_or(false)
                {
                    return Err("Cancelled.");
                }
                cx.background_executor()
                    .spawn(async move { then(batch) })
                    .await
            }
            .await;
            let _ = weak.update_in(cx, |s, _, cx| {
                if s.account.epoch == epoch {
                    s.hub.notice = task.unwrap_or_else(|e| Some(e.to_owned()));
                    cx.notify()
                }
            });
        })
        .detach()
    }
}

/// Numbered so two files with the same name both survive in one folder.
#[cfg(any(target_os = "macos", test))]
fn numbered(dir: &Path, index: usize, name: &str) -> PathBuf {
    dir.join(format!("{}-{name}", index + 1))
}

/// A free name in `dir`: `report.pdf`, then `report 2.pdf`, never replacing a file.
fn available(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    if !path.exists() {
        return path;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} {n}{ext}")))
        .find(|p| !p.exists())
        .unwrap_or(path)
}

fn save_copies(dir: &Path, files: Vec<(String, Vec<u8>)>) -> Result<Option<String>, &'static str> {
    let n = files.len();
    for (name, bytes) in files {
        knowledge::write_copy(&available(dir, &name), &bytes)?;
    }
    Ok(Some(format!(
        "Saved {} to {}",
        hig::count(n as i64, "copy", "copies"),
        dir.display()
    )))
}

/// Quick Look itself is a system service; only the window around it was ours.
#[cfg(target_os = "macos")]
fn quick_look(files: Vec<(String, Vec<u8>)>) -> Result<Option<String>, &'static str> {
    use std::process::{Command, Stdio};
    let dir = tempfile::Builder::new()
        .prefix("vesper-quick-look-")
        .tempdir()
        .map_err(|_| "Couldn’t prepare Quick Look.")?;
    let mut paths = vec![];
    for (i, (name, bytes)) in files.into_iter().enumerate() {
        let path = numbered(dir.path(), i, &name);
        knowledge::write_copy(&path, &bytes)?;
        paths.push(path);
    }
    let mut child = Command::new("/usr/bin/qlmanage")
        .arg("-p")
        .args(&paths)
        .env_clear()
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Quick Look is unavailable.")?;
    // The previews read from the folder until Quick Look closes.
    std::thread::spawn(move || {
        let _ = child.wait();
        drop(dir);
    });
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn the_selection_saves_copies_into_a_chosen_folder(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().to_path_buf();
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(850.)), |w, cx| {
            let client = crate::live::documents_fixture_result(
                cx,
                |_, _, _| Ok(json!({"items":[]})),
                |_| b"bytes".to_vec(),
            );
            let ws = cx.new(|cx| Workspace::new(w, cx));
            ws.update(cx, |s, cx| {
                s.show_route(Route::Library, w, cx);
                s.client = Some(client);
                let l = &mut s.hub.library;
                l.selecting = true;
                l.items = vec![
                    json!({"id":"A","filename":"alpha.txt","kind":"file"}),
                    json!({"id":"B","filename":"alpha.txt","kind":"file"}),
                ];
                l.refilter(cx);
                l.selected.select_all(&l.ids());
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let save = ui
            .debug_bounds("hub-Save copies…")
            .expect("Save copies is offered for a file selection");
        ui.simulate_click(save.center(), Default::default());
        ui.run_until_parked();
        cx.simulate_path_prompt_response(move |o| {
            assert!(o.directories && !o.files);
            Some(vec![target])
        });
        ui.run_until_parked();
        assert_eq!(
            std::fs::read(dir.path().join("alpha.txt")).unwrap(),
            b"bytes"
        );
        assert!(dir.path().join("alpha 2.txt").exists());
        let view = view.unwrap();
        ui.read(|cx| {
            let notice = view.read(cx).hub.notice.clone().unwrap_or_default();
            assert!(notice.starts_with("Saved 2 copies"), "{notice}");
        });
    }

    #[test]
    fn saved_copies_never_replace_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let files = vec![
            ("report.pdf".to_owned(), b"one".to_vec()),
            ("report.pdf".to_owned(), b"two".to_vec()),
            ("notes".to_owned(), b"three".to_vec()),
            ("notes".to_owned(), b"four".to_vec()),
        ];
        let notice = save_copies(dir.path(), files).unwrap().unwrap();
        assert!(notice.starts_with("Saved 4 copies to "));
        let read = |name: &str| std::fs::read(dir.path().join(name)).unwrap();
        assert_eq!(read("report.pdf"), b"one");
        assert_eq!(read("report 2.pdf"), b"two");
        assert_eq!(read("notes"), b"three");
        assert_eq!(read("notes 2"), b"four");
        assert_eq!(numbered(dir.path(), 0, "a.png"), dir.path().join("1-a.png"));
    }
}

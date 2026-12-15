use super::*;

use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt, path::Path};

pub(in crate::shell::knowledge) fn suggested_name(title: &str) -> String {
    let leaf = title.rsplit(['/', '\\', ':']).next().unwrap_or_default();
    let name: String = leaf
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    let name = name.trim().trim_start_matches('.').trim();
    if name.is_empty() || name.len() > 240 {
        "attachment".into()
    } else {
        name.into()
    }
}

pub(super) fn can_open(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    const DOCUMENTS: &[&str] = &[
        "png", "jpg", "jpeg", "gif", "webp", "heic", "avif", "tif", "tiff", "mp4", "mov", "webm",
        "m4v", "m4a", "mp3", "ogg", "flac", "wav", "txt", "md", "json", "pdf", "csv", "tsv",
        "docx", "pptx", "xlsx",
    ];
    DOCUMENTS.iter().any(|item| ext.eq_ignore_ascii_case(item))
}

pub(in crate::shell::knowledge) fn write_copy(
    path: &Path,
    bytes: &[u8],
) -> Result<(), &'static str> {
    if bytes.is_empty() {
        return Err("Empty attachment");
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                "Choose a new name to keep the existing file."
            } else {
                "Couldn’t create the file."
            }
        })?;
    if file.write_all(bytes).is_err() {
        let _ = std::fs::remove_file(path);
        return Err("Couldn’t save the entire file.");
    }
    Ok(())
}

impl Workspace {
    pub(super) fn download_note_asset(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let k = &mut self.knowledge;
        if k.assets.downloading.is_some() {
            return;
        }
        let Some(card) = k.assets.selected() else {
            return;
        };
        let Some(id) = card.asset.clone() else { return };
        let editor = k.editor.entity_id();
        let dir = std::env::home_dir().unwrap_or_else(std::env::temp_dir);
        let pick = cx.prompt_for_new_path(&dir, Some(&suggested_name(&card.title)));
        k.assets.downloading = Some(id.clone());
        k.assets.error = None;
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let current = |k: &Knowledge| {
                k.editor.entity_id() == editor
                    && k.generation == k.assets.generation
                    && k.assets.cards.iter().any(|c| c.asset.as_ref() == Some(&id))
            };
            let result = async {
                let Some(path) = pick
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .ok_or("Couldn’t open the save dialog.")?
                else {
                    return Ok(None);
                };
                let rx = this
                    .update_in(cx, |ws, _, _| {
                        if !current(&ws.knowledge) {
                            return None;
                        }
                        ws.client
                            .as_ref()
                            .map(|client| client.asset_bytes(id.clone()))
                    })
                    .ok()
                    .flatten()
                    .ok_or("Attachment unavailable")?;
                let bytes = rx.recv().await.map_err(|_| "Session ended")??;
                if !this
                    .read_with(cx, |ws, _| current(&ws.knowledge))
                    .unwrap_or(false)
                {
                    return Ok(None);
                }
                cx.background_executor()
                    .spawn(async move {
                        write_copy(&path, &bytes)?;
                        Ok::<_, &'static str>(Some(path))
                    })
                    .await
            }
            .await;
            let _ = this.update_in(cx, |ws, _, cx| {
                let k = &mut ws.knowledge;
                if k.editor.entity_id() != editor {
                    return;
                }
                k.assets.downloading = None;
                if current(k) {
                    match result {
                        Ok(Some(path)) => {
                            k.assets.saved.insert(id.clone(), path);
                        }
                        Ok(None) => {}
                        Err(e) => k.assets.error = Some(e.into()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // The download itself never opens an application. These actions are
    // available only for a local copy explicitly chosen by the user.
    pub(super) fn show_note_copy(&mut self, open: bool, cx: &mut Context<Self>) {
        let a = &mut self.knowledge.assets;
        let Some(id) = a.selected().and_then(|c| c.asset.clone()) else {
            return;
        };
        let Some(path) = a.saved.get(&id) else { return };
        if !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
            a.saved.remove(&id);
            a.error = Some("The saved file moved. Download another copy.".into());
            cx.notify();
        } else if !open {
            cx.reveal_path(path);
        } else if can_open(path) {
            cx.open_with_system(path);
        }
    }
}

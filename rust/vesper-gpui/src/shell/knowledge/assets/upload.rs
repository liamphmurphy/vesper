use super::*;

use std::ops::Range;
use vesper_client_knowledge::core::{
    api_helpers::UploadedAssetEmbedInput, shell::markdown_embed_block,
};

pub(super) fn upload_ref(value: Value) -> Result<String, &'static str> {
    const INVALID: &str = "Invalid upload response";
    let id = value["id"].as_str().filter(|id| valid(id)).ok_or(INVALID)?;
    let upload: UploadedAssetEmbedInput =
        serde::Deserialize::deserialize(&value).map_err(|_| INVALID)?;
    let reference = upload.ref_val;
    let Some((key, _)) = reference
        .strip_prefix("attachment:")
        .and_then(|r| r.split_once('/'))
    else {
        return Err(INVALID);
    };
    if key != id
        || asset_id(&upload.url) != Some(id)
        || reference.contains(['[', ']', '\n', '\r', '|', '#', '^', '`'])
    {
        return Err(INVALID);
    }
    Ok(reference)
}

// Match the Mac editor's drop behavior. Preserve selected prose and insert a
// standalone block after it, with one undo step for the whole batch.
pub(super) fn insertion(text: &str, end: usize, refs: &[String]) -> Option<String> {
    let before = text.get(..end)?;
    let prefix = if before.is_empty() || before.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    Some(format!("{prefix}{}\n", markdown_embed_block(refs)))
}

#[derive(PartialEq)]
pub(super) struct Anchor {
    pub(super) text: SharedString,
    pub(super) selection: Range<usize>,
}

impl Anchor {
    fn current(k: &Knowledge, cx: &App) -> Self {
        let s = k.editor.read(cx);
        Self {
            text: s.value(),
            selection: s.selected_range(),
        }
    }
}

impl Workspace {
    fn can_attach(&self) -> bool {
        let k = &self.knowledge;
        self.nav.current() == NOTE
            && k.editable()
            && !k.loading
            && !k.graph_open
            && k.pending.is_none()
    }

    pub(in crate::shell) fn attach_to_note(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_attach() {
            return;
        }
        let editor = self.knowledge.editor.entity_id();
        let anchor = Anchor::current(&self.knowledge, cx);
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let result = pick.await;
            let _ = this.update_in(cx, |ws, w, cx| {
                if ws.knowledge.editor.entity_id() != editor || !ws.can_attach() {
                    return;
                }
                match result {
                    Ok(Ok(Some(files))) => ws.upload_note_files(files, anchor, w, cx),
                    Ok(Ok(None)) => return,
                    _ => ws.knowledge.assets.error = Some("Couldn’t open the file picker.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::shell) fn drop_note_files(
        &mut self,
        files: Vec<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.can_attach() {
            self.upload_note_files(files, Anchor::current(&self.knowledge, cx), w, cx);
        }
    }

    fn upload_note_files(
        &mut self,
        mut files: Vec<PathBuf>,
        anchor: Anchor,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &mut self.knowledge;
        if k.assets.uploading.is_some() || !k.assets.pending.is_empty() {
            k.assets.error = Some("Finish the current attachment before adding more files.".into());
            cx.notify();
            return;
        }
        if self.client.is_none() || self.desktop.offline || self.desktop.expired {
            k.assets.error = Some("Reconnect to attach files.".into());
            cx.notify();
            return;
        }
        let mut seen = HashSet::new();
        files.retain(|file| seen.insert(file.clone()));
        let count = files.len();
        if count == 0 {
            return;
        }
        k.assets.error = None;
        k.assets.uploading = Some("Attaching…".into());
        let editor = k.editor.entity_id();
        let generation = k.generation;
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let current =
                |k: &Knowledge| k.editor.entity_id() == editor && k.generation == generation;
            let mut refs = Vec::new();
            let mut failed = Vec::new();
            // One file in flight at a time keeps memory bounded and preserves
            // picker order even when some uploads fail.
            for (index, path) in files.into_iter().enumerate() {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let request = this.update_in(cx, |ws, _, cx| {
                    let k = &mut ws.knowledge;
                    if !current(k) {
                        return None;
                    }
                    k.assets.uploading =
                        Some(format!("Attaching {} of {count} · {name}", index + 1));
                    cx.notify();
                    ws.client.as_ref().map(|client| client.asset_upload(path))
                });
                let Ok(Some(rx)) = request else { return };
                match rx
                    .recv()
                    .await
                    .unwrap_or(Err("Session ended"))
                    .and_then(upload_ref)
                {
                    Ok(reference) => refs.push(reference),
                    Err(e) => failed.push(format!("{name} ({e})")),
                }
            }
            let _ = this.update_in(cx, |ws, w, cx| {
                let k = &mut ws.knowledge;
                if !current(k) {
                    return;
                }
                k.assets.uploading = None;
                if !failed.is_empty() {
                    k.assets.error = Some(format!(
                        "Couldn’t attach {} · {}",
                        failed.len(),
                        failed[..failed.len().min(3)].join(", ")
                    ));
                }
                k.assets.pending = refs;
                if anchor == Anchor::current(k, cx) {
                    ws.insert_note_files(w, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn insert_note_files(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_attach() {
            return;
        }
        let k = &mut self.knowledge;
        let refs = &k.assets.pending;
        if refs.is_empty() || k.assets.generation != k.generation {
            return;
        }
        let inserted = k.editor.update(cx, |s, cx| {
            if s.marked_text_range(w, cx).is_some() {
                return false;
            }
            let end = s.selected_range().end;
            let Some(block) = insertion(&s.value(), end, refs) else {
                return false;
            };
            s.set_selected_range(end..end, cx);
            s.replace(block, w, cx);
            s.focus(w, cx);
            true
        });
        if inserted {
            k.assets.inserted = Some(markdown_embed_block(&refs[..1]));
            k.assets.pending.clear();
            k.assets.collapsed = false;
            self.save_note(w, cx);
        }
        cx.notify();
    }
}

//! Import a new document or export the exact Markdown buffer, including
//! unsaved edits. No existing note or local file is replaced.
use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit_assets::IconName as Glyph;
use std::{io::Read, path::Path};

const LIMIT: u64 = 2_000_000;
fn read_document(path: &Path) -> Result<(String, String), &'static str> {
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| matches!(s.to_lowercase().as_str(), "md" | "markdown" | "txt"))
    {
        return Err("Choose a Markdown or plain text file.");
    }
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    if title.is_empty() || title == "." || title == ".." || title.contains(['\\', '\n', '\r']) {
        return Err("Choose a file with a valid page name.");
    }
    if !path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
    {
        return Err("Choose a regular file up to 2 MB.");
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .map_err(|_| "Couldn’t open the file.")?
        .take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|_| "Couldn’t read this file as UTF-8.")?;
    if text.len() as u64 > LIMIT || text.contains('\0') {
        return Err("Choose UTF-8 text up to 2 MB.");
    }
    Ok((
        title.to_string(),
        text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned(),
    ))
}

impl Workspace {
    pub(super) fn note_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let editable = self.knowledge.editable();
        let folders = self.feature_on(crate::shell::features::FOLDER_SYNC);
        let generation = self.knowledge.generation;
        tool("Knowledge actions", Glyph::Ellipsis).dropdown_menu_with_anchor(
            Anchor::TopRight,
            move |mut menu, _, _| {
                for (title, command) in [
                    ("New document…", 0),
                    ("Attach files…", 1),
                    ("Import Markdown…", 2),
                    ("Export Markdown…", 3),
                    ("Export Word…", 6),
                    ("Copy selection as Markdown", 7),
                    #[cfg(target_os = "macos")]
                    ("Copy rich text", 8),
                    ("Vault graph", 4),
                    ("Linked folders…", 9),
                    ("Vault imports…", 10),
                    ("Refresh", 5),
                ] {
                    if !editable && matches!(command, 1 | 3 | 6..=8) || !folders && command == 9 {
                        continue;
                    }
                    let owner = owner.clone();
                    menu = menu.item(PopupMenuItem::new(title).on_click(move |_, w, cx| {
                        let _ = owner.update(cx, |ws, cx| {
                            if ws.knowledge.generation != generation {
                                return;
                            }
                            match command {
                                0 => {
                                    ws.sidebar_open = true;
                                    ws.knowledge.panel = false;
                                    ws.new_document_dialog(w, cx)
                                }
                                9 => ws.folder_bindings(w, cx),
                                10 => ws.vault_jobs(w, cx),
                                1 => ws.attach_to_note(w, cx),
                                2 => ws.import_document(w, cx),
                                3 => ws.export_document(w, cx),
                                4 => ws.show_graph(w, cx),
                                6..=8 => {
                                    use vesper_client_knowledge::panels::doc_editor::*;
                                    let e = ws.knowledge.editor.read(cx);
                                    let md = e.value();
                                    let selected =
                                        md.get(e.selected_range()).filter(|t| !t.is_empty());
                                    let name =
                                        ws.knowledge.page["title"].as_str().unwrap_or("Document");
                                    match command {
                                        6 => ws.export_artwork(
                                            format!("{name}.docx"),
                                            kl_doc_export_docx(md.to_string(), name.to_string()),
                                            w,
                                            cx,
                                        ),
                                        7 => {
                                            if let Some(t) = selected {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    t.to_string(),
                                                ))
                                            } else {
                                                ws.knowledge.error =
                                                    Some("Select text in the editor first.".into())
                                            }
                                        }
                                        #[cfg(target_os = "macos")]
                                        8 => {
                                            use objc2_app_kit::NSPasteboard;
                                            use objc2_foundation::NSString;
                                            let pb = NSPasteboard::generalPasteboard();
                                            let text = selected.unwrap_or(md.as_ref());
                                            let html =
                                                kl_doc_render_html(text.to_string(), name.into());
                                            pb.clearContents();
                                            pb.setString_forType(
                                                &NSString::from_str(&html),
                                                &NSString::from_str("public.html"),
                                            );
                                            pb.setString_forType(
                                                &NSString::from_str(text),
                                                &NSString::from_str("public.utf8-plain-text"),
                                            );
                                        }
                                        _ => {}
                                    }
                                    cx.notify()
                                }
                                _ => ws.sync_knowledge(w, cx),
                            }
                        });
                    }));
                }
                menu
            },
        )
    }
    fn export_document(&self, w: &mut Window, cx: &mut Context<Self>) {
        let title = self.knowledge.page["title"].as_str().unwrap_or("Document");
        let name = format!("{}.md", assets::download::suggested_name(title));
        let text = self.knowledge.editor.read(cx).value();
        let pick = cx.prompt_for_new_path(
            &std::env::home_dir().unwrap_or_else(std::env::temp_dir),
            Some(&name),
        );
        cx.spawn_in(w, async move |this, cx| {
            let result = match pick.await {
                Ok(Ok(None)) => return,
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move { assets::download::write_copy(&path, text.as_bytes()) })
                        .await
                }
                _ => Err("Couldn’t open the save dialog."),
            };
            if let Err(e) = result {
                let _ = this.update_in(cx, |ws, _, cx| {
                    ws.knowledge.error = Some(e.into());
                    cx.notify()
                });
            }
        })
        .detach()
    }
    fn import_document(&self, w: &mut Window, cx: &mut Context<Self>) {
        let stamp = (self.knowledge.generation, self.knowledge.reading);
        let folder = self.note_folder();
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import as new document".into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            let result = match pick.await {
                Ok(Ok(None)) => return,
                Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                    cx.background_executor()
                        .spawn(async move { read_document(&paths.remove(0)) })
                        .await
                }
                _ => Err("Couldn’t open the selected file."),
            };
            let _ = this.update_in(cx, |ws, w, cx| {
                if ws.nav.current() != NOTE
                    || stamp != (ws.knowledge.generation, ws.knowledge.reading)
                {
                    return;
                }
                match result {
                    Ok((title, text)) => {
                        ws.go_note(Destination::Import(title, folder, text), w, cx)
                    }
                    Err(e) => ws.knowledge.error = Some(e.into()),
                }
                cx.notify()
            });
        })
        .detach()
    }
}

#[cfg(test)]
#[test]
fn markdown_round_trip_never_replaces_a_file() {
    let dir = std::env::temp_dir().join(format!("gpui-md-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("Review.md");
    let sample = "# Café\n[[🌙]]\n";
    assets::download::write_copy(&path, sample.as_bytes()).unwrap();
    assert!(assets::download::write_copy(&path, b"replace").is_err());
    assert_eq!(
        read_document(&path).unwrap(),
        ("Review".into(), sample.into())
    );
    std::fs::remove_dir_all(dir).unwrap();
}

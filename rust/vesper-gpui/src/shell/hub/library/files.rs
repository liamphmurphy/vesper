use super::*;
use crate::live::media::Preview;
use std::path::PathBuf;
impl Workspace {
    pub(super) fn library_preview(&mut self, id: &str, poster: bool, w: &mut Window, cx: &mut Cx) {
        let Some(client) = &self.client else { return };
        let l = &mut self.hub.library;
        if !valid(id)
            || l.pending.len() >= 4
            || l.thumbnail(id).is_some()
            || !l.pending.insert(id.into())
        {
            return;
        }
        let pdf = !poster
            && l.items
                .iter()
                .any(|v| v["id"] == id && media::kind(v) == Some(media::Kind::Pdf));
        let client = client.clone();
        let id = id.to_owned();
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            let result = if pdf {
                match client.library_bytes(id.clone()).recv().await {
                    Ok(Ok(bytes)) => {
                        cx.background_executor()
                            .spawn(async move {
                                knowledge::render_pdf_page(&bytes, 1, 400).map(|(png, _)| png)
                            })
                            .await
                    }
                    _ => Err("Preview unavailable"),
                }
            } else {
                let path = if poster {
                    logic::poster_path(&id)
                } else {
                    logic::content_path(&id, false)
                };
                match client.preview(path).recv().await {
                    Ok(Ok(Preview::Png(data))) => Ok(data),
                    _ => Err("Preview unavailable"),
                }
            };
            let photo = result.map(|data| Arc::new(Image::from_bytes(ImageFormat::Png, data)));
            let _ = this.update_in(cx, |s, _, cx| {
                let l = &mut s.hub.library;
                if s.account.epoch != epoch {
                    return;
                }
                l.pending.remove(&id);
                if l.cache.len() >= 48 {
                    l.cache.pop_front();
                }
                l.cache.push_back((id, photo));
                if s.route() == Some(Route::Library) {
                    cx.notify()
                }
            });
        })
        .detach()
    }
    pub(super) fn pick_library_file(&mut self, w: &mut Window, cx: &mut Cx) {
        let epoch = self.account.epoch;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Upload to Library".into()),
        });
        cx.spawn_in(w, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picker.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |s, w, cx| {
                    if epoch == s.account.epoch && s.route() == Some(Route::Library) {
                        s.upload_library(path, w, cx)
                    }
                });
            }
        })
        .detach()
    }
    pub(in crate::shell) fn upload_library(&mut self, file: PathBuf, w: &mut Window, cx: &mut Cx) {
        if self.hub.busy {
            return;
        }
        let Some(client) = &self.client else { return };
        let epoch = self.account.epoch;
        let rx = client.library_upload(file);
        self.hub.busy = true;
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = rx.recv().await.unwrap_or(Err("Upload interrupted"));
            let _ = this.update_in(cx, |s, w, cx| {
                if epoch != s.account.epoch {
                    return;
                }
                s.hub.busy = false;
                match result {
                    Err(e) => s.hub.notice = Some(e.into()),
                    Ok(v) => {
                        if let Some(&(kind, _)) = KINDS.iter().find(|(k, _)| v["kind"] == *k) {
                            s.library_choose(kind, false, w, cx);
                            // The virtualized grid may not paint while the window is obscured.
                            // Prime the uploaded image using the same bounded preview cache.
                            if kind == "image" {
                                s.library_preview(field(&v, "id"), v["has_poster"] == true, w, cx);
                            }
                        }
                        s.hub.notice = Some(format!("Uploaded {}", title(&v)))
                    }
                }
                cx.notify()
            });
        })
        .detach()
    }
    pub(super) fn library_download(
        &mut self,
        v: &Value,
        preview: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let id = string(v, "id");
        if !valid(&id) || self.hub.busy {
            return;
        }
        let name = knowledge::suggested_name(field(v, "filename"));
        if preview
            && (logic::is_pdf(v["content_type"].as_str()) || name.to_lowercase().ends_with(".pdf"))
        {
            self.open_pdf_reader(id, true, name, w, cx);
            return;
        }
        let epoch = self.account.epoch;
        let pick = (!preview).then(|| {
            cx.prompt_for_new_path(
                &std::env::home_dir().unwrap_or_else(std::env::temp_dir),
                Some(&name),
            )
        });
        self.hub.busy = true;
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = async {
                let path = if let Some(pick) = pick {
                    let Some(p) = pick.await.ok().and_then(Result::ok).flatten() else {
                        return Ok(None);
                    };
                    Some(p)
                } else {
                    None
                };
                let rx = this
                    .update_in(cx, |s, _, _| {
                        s.client
                            .as_ref()
                            .filter(|_| s.account.epoch == epoch)
                            .map(|c| c.library_bytes(id))
                    })
                    .ok()
                    .flatten()
                    .ok_or("Session changed")?;
                let bytes = rx.recv().await.map_err(|_| "Session ended")??;
                if !this
                    .update_in(cx, |s, _, _| s.account.epoch == epoch)
                    .unwrap_or(false)
                {
                    return Err("Session changed");
                }
                cx.background_executor()
                    .spawn(async move {
                        if let Some(path) = path {
                            knowledge::write_copy(&path, &bytes)?;
                            Ok(Some(path))
                        } else {
                            open_reader(bytes, name)?;
                            Ok(None)
                        }
                    })
                    .await
            }
            .await;
            let _ = this.update_in(cx, |s, _, cx| {
                if epoch != s.account.epoch {
                    return;
                }
                s.hub.busy = false;
                match result {
                    Ok(Some(path)) => cx.reveal_path(&path),
                    Err(e) => s.hub.notice = Some(e.into()),
                    _ => {}
                }
                cx.notify()
            });
        })
        .detach()
    }
}
#[cfg(target_os = "macos")]
pub(in crate::shell::hub) fn open_reader(bytes: Vec<u8>, name: String) -> Result<(), &'static str> {
    reader_mode(bytes, name, None, 0)
}
#[cfg(target_os = "macos")]
pub(in crate::shell) fn reader_mode(
    bytes: Vec<u8>,
    name: String,
    mode: Option<&str>,
    ms: i64,
) -> Result<(), &'static str> {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let path = std::env::current_exe()
        .map_err(|_| "Missing app bundle")?
        .with_file_name("VesperReader");
    let mut child = Command::new(path)
        .arg(name)
        .args(mode)
        .env_clear()
        .env("VESPER_SEEK_MS", ms.to_string())
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|_| "Open the Mac bundle to preview this file.")?;
    let result = child
        .stdin
        .take()
        .ok_or("Reader unavailable")?
        .write_all(&bytes);
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    result.map_err(|_| "Could not open the reader.")
}
/// Renders a print job to PDF without opening a window; the GPUI viewer shows it.
#[cfg(target_os = "macos")]
pub(in crate::shell::hub) fn render_document(
    job: Vec<u8>,
    title: String,
) -> Result<Vec<u8>, &'static str> {
    use std::{
        io::{Read, Write},
        process::{Command, Stdio},
    };
    let path = std::env::current_exe()
        .map_err(|_| "Missing app bundle")?
        .with_file_name("VesperReader");
    let mut child = Command::new(path)
        .arg(title)
        .arg("--render-document")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Open the Mac bundle to print.")?;
    let (Some(mut input), Some(mut output)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        return Err("Printing is unavailable.");
    };
    // Feed the job on its own thread so a large document can't fill both pipes.
    let writer = std::thread::spawn(move || input.write_all(&job));
    let mut pdf = Vec::new();
    let read = output.read_to_end(&mut pdf).is_ok();
    let wrote = writer.join().is_ok_and(|r| r.is_ok());
    let exited = child.wait().is_ok_and(|s| s.success());
    if read && wrote && exited && pdf.starts_with(b"%PDF-") {
        Ok(pdf)
    } else {
        Err("Couldn’t render the document for printing.")
    }
}
/// The system print dialog stays native, like the file pickers.
#[cfg(target_os = "macos")]
pub(in crate::shell::hub) fn print_pdf(bytes: Vec<u8>, name: String) -> Result<(), &'static str> {
    reader_mode(bytes, name, Some("--print"), 0)
}
/// Linux desktops print from the document viewer the portal opens.
#[cfg(not(target_os = "macos"))]
pub(in crate::shell::hub) fn print_pdf(bytes: Vec<u8>, name: String) -> Result<(), &'static str> {
    open_reader(bytes, name)
}
#[cfg(not(target_os = "macos"))]
pub(in crate::shell::hub) fn open_reader(bytes: Vec<u8>, name: String) -> Result<(), &'static str> {
    use std::io::Write;
    let ext = std::path::Path::new(&name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "pdf"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "mp3"
            | "m4a"
            | "wav"
            | "mp4"
            | "webm"
            | "mov"
            | "txt"
            | "md"
    ) {
        return Err("Save a copy to open this file type.");
    }
    let path = std::env::var_os("XDG_RUNTIME_DIR").ok_or("Missing runtime directory")?;
    let mut copy = tempfile::Builder::new()
        .prefix("vesper-preview-")
        .suffix(&format!(".{ext}"))
        .tempfile_in(path)
        .map_err(|_| "Cannot create preview")?;
    copy.write_all(&bytes).map_err(|_| "Cannot write preview")?;
    if !crate::shell::linux::open_preview(copy.path()) {
        return Err("Cannot open this preview. Check the OpenURI desktop portal.");
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(120));
        drop(copy);
    });
    Ok(())
}

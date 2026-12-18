//! An offscreen browser in a private network namespace. No socket, credentials,
//! host display, clipboard or GPUI object crosses the process boundary.
use super::*;
use serde_json::json;
use std::{
    cell::Cell,
    io::{Read, Write},
    process::{Command, Stdio},
    rc::Rc,
    sync::Arc,
};

#[derive(Clone)]
pub(super) struct Browser {
    pub(super) command: async_channel::Sender<Value>,
    frame: Option<Arc<Image>>,
    tick: Rc<Cell<bool>>,
    failed: bool,
    focus: FocusHandle,
}
fn serve(
    html: String,
    bridge: Option<async_channel::Sender<String>>,
    commands: async_channel::Receiver<Value>,
    frames: async_channel::Sender<Vec<u8>>,
) -> std::io::Result<()> {
    let mut child = Command::new("/usr/bin/unshare")
        .env_clear()
        .current_dir("/")
        .env("PATH", "/usr/bin:/bin")
        .env("QT_QPA_PLATFORM", "offscreen")
        .env("QT_QUICK_BACKEND", "software")
        .args([
            "--user",
            "--map-current-user",
            "--net",
            "/usr/bin/python3",
            "-I",
            "-u",
            "-c",
            include_str!("preview.py"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let lifetime = commands.clone();
    let deadline = Arc::new(std::sync::Mutex::new(Some(std::time::Instant::now())));
    let pending = deadline.clone();
    let io = std::thread::spawn(move || -> std::io::Result<()> {
        writeln!(input, "{}", json!([html, bridge.is_some()]))?;
        loop {
            let mut len = [0; 4];
            output.read_exact(&mut len)?;
            // High bit indicates a bounded message from the trusted app host.
            // Ordinary previews have no message channel.
            let word = u32::from_be_bytes(len);
            let size = (word & 0x7fff_ffff) as usize;
            if word >> 31 != 0 {
                let Some(tx) = &bridge else {
                    break;
                };
                if size > 1024 * 1024 {
                    break;
                }
                let mut msg = vec![0; size];
                output.read_exact(&mut msg)?;
                if let Ok(s) = String::from_utf8(msg) {
                    let _ = tx.try_send(s);
                }
                continue;
            }
            if size == 0 || size > 4 * 1024 * 1024 {
                break;
            }
            let mut data = vec![0; size];
            output.read_exact(&mut data)?;
            *pending.lock().unwrap() = None;
            if frames.send_blocking(data).is_err() {
                break;
            }
            let Ok(msg) = commands.recv_blocking() else {
                break;
            };
            *pending.lock().unwrap() = Some(std::time::Instant::now());
            writeln!(input, "{msg}")?;
        }
        Ok(())
    });
    while !io.is_finished()
        && !lifetime.is_closed()
        && !deadline
            .lock()
            .unwrap()
            .is_some_and(|start| start.elapsed().as_secs() > 15)
    {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(())
}
impl Browser {
    pub(super) fn new(
        html: String,
        bridge: Option<async_channel::Sender<String>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (command, commands) = async_channel::bounded(32);
        let (frames, rx) = async_channel::bounded(1);

        std::thread::spawn(move || {
            let _ = serve(html, bridge, commands, frames);
        });
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(data) = rx.recv().await {
                if this
                    .update_in(cx, |s: &mut Browser, w, _| {
                        s.frame = Some(Arc::new(Image::from_bytes(ImageFormat::Png, data)));
                        w.refresh()
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update_in(cx, |s, w, _| {
                s.failed = true;
                w.refresh()
            });
        })
        .detach();
        Browser {
            command,
            frame: None,
            tick: Rc::default(),
            failed: false,
            focus: cx.focus_handle(),
        }
    }
}
pub(super) fn app_surface(browser: &Entity<Browser>, cx: &mut App) -> Div {
    surface(
        &browser.read(cx).clone(),
        div().flex_1().min_w_0().overflow_hidden(),
        false,
        true,
        cx,
    )
}
pub(super) fn inline(source: &str, hidden: bool, w: &mut Window, cx: &mut App) -> Div {
    let attempt = w.use_keyed_state("browser-settings", cx, |_, _| (0usize, false, false));
    let (index, collapsed, show_source) = *attempt.read(cx);
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    source.hash(&mut hash);
    let browser = w.use_keyed_state(
        format!("offline-browser-{index}-{}", hash.finish()),
        cx,
        |w, cx| Browser::new(super::inline::isolated(source), None, w, cx),
    );
    let view = viewer::Viewer::new(w, cx);
    let header = viewer::interactive_header(&view, show_source, collapsed, move |action, w, cx| {
        attempt.update(cx, |s, _| match action {
            "reload" => *s = (s.0 + 1, false, false),
            "collapse" => s.1 = !s.1,
            _ => {
                s.2 = !s.1 && !s.2;
                s.1 = false
            }
        });
        w.refresh()
    });
    let mut panel = div()
        .flex()
        .flex_col()
        .w_full()
        .rounded_lg()
        .bg(rgb(SURFACE))
        .child(header);
    if !collapsed {
        panel = if show_source {
            panel.child(rich::source_code("preview-html", source, "html"))
        } else {
            surface(&browser.read(cx).clone(), panel, hidden, view.full, cx)
        };
    }
    view.wrap(panel, cx)
}
fn surface(b: &Browser, panel: Div, hidden: bool, large: bool, cx: &mut App) -> Div {
    if b.failed {
        return panel.child(
            "Preview unavailable. Check Qt WebEngine and Linux user namespace support, then retry.",
        );
    }
    let Some(image) = b.frame.clone() else {
        return panel.child("Loading offline preview…");
    };
    let tx = b.command.clone();
    let keys = tx.clone();
    let focus = b.focus.clone();
    let area = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let capture = area.clone();
    let tick = tx.clone();
    let timer = b.tick.clone();
    if !hidden && !timer.replace(true) {
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            timer.set(false);
            if tick.is_empty() {
                let _ = tick.try_send(json!(["frame"]));
            }
        })
        .detach();
    }
    panel.child(
        div()
            .relative()
            .id("interactive-surface")
            .track_focus(&b.focus)
            .w_full()
            .when(!large, |d| d.max_w(px(680.)))
            .aspect_ratio(1.6)
            .child(img(image).size_full())
            .child(
                canvas(move |b, _, _| capture.set(b), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .on_click(move |e, w, cx| {
                let bounds = area.get();
                let pos = e.position() - bounds.origin;
                let x = (960. * f32::from(pos.x) / f32::from(bounds.size.width)) as i32;
                let y = (600. * f32::from(pos.y) / f32::from(bounds.size.height)) as i32;
                w.focus(&focus, cx);
                let _ = tx.try_send(json!(["click", x, y]));
                cx.stop_propagation()
            })
            .on_key_down(move |e, _, cx| {
                let k = &e.keystroke;
                if !k.modifiers.platform && !k.modifiers.control && k.key != "escape" {
                    let _ = keys.try_send(json!(["key", k.key_char.as_ref().unwrap_or(&k.key)]));
                    cx.stop_propagation();
                }
            }),
    )
}

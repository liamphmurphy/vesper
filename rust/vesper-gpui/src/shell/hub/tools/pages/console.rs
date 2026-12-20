use super::*;
use crate::live::console::{Input as RemoteInput, Output, TerminalRow};
use crate::shell::style as hig;
use std::{cell::Cell, rc::Rc, sync::Arc};
use vesper_client_workbenches::engineering::tools::desktop_viewer as dt;

pub(super) struct Console {
    input: async_channel::Sender<RemoteInput>,
    dimensions: Rc<Cell<(u16, u16)>>,
    held: std::cell::RefCell<Vec<u16>>,
    right: Cell<bool>,
    selection: Option<(usize, usize)>,
    audio: bool,
    _blur: Subscription,
    _focus: Subscription,
    captured: bool,
    connected: bool,
    focus: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    pressed: Cell<bool>,
    terminal: bool,
    frame: Option<(Arc<RenderImage>, u32, u32)>,
    text: Vec<TerminalRow>,
    cursor: (u16, u16),
    error: Option<&'static str>,
    _task: Task<()>,
}
fn release_shortcut(key: &Keystroke) -> bool {
    let m = &key.modifiers;
    m.control && m.alt && !m.shift && !m.platform && key.key == "g"
}
fn key_sequence(key: &Keystroke) -> Option<Vec<u8>> {
    if key.modifiers.platform {
        return None;
    }
    let raw = key.key.as_str();
    let mut out = match raw {
        "enter" | "return" => b"\r".to_vec(),
        "tab" => b"\t".to_vec(),
        "backspace" => vec![127],
        "escape" => vec![27],
        "space" => vec![32],
        "up" => b"\x1b[A".to_vec(),
        "down" => b"\x1b[B".to_vec(),
        "left" => b"\x1b[D".to_vec(),
        "right" => b"\x1b[C".to_vec(),
        "home" => b"\x1b[H".to_vec(),
        "end" => b"\x1b[F".to_vec(),
        "delete" => b"\x1b[3~".to_vec(),
        _ if key.modifiers.control && raw.len() == 1 && raw.as_bytes()[0].is_ascii_alphabetic() => {
            vec![raw.as_bytes()[0] & 31]
        }
        _ => key
            .key_char
            .as_deref()
            .or_else(|| (raw.len() == 1).then_some(raw))?
            .as_bytes()
            .to_vec(),
    };
    if key.modifiers.alt {
        out.insert(0, 27)
    }
    Some(out)
}
fn guest_key(k: &str) -> Option<u16> {
    // Physical positions expected by the shared Apple-to-evdev table.
    let table = [
        "a",
        "s",
        "d",
        "f",
        "h",
        "g",
        "z",
        "x",
        "c",
        "v",
        "",
        "b",
        "q",
        "w",
        "e",
        "r",
        "y",
        "t",
        "1",
        "2",
        "3",
        "4",
        "6",
        "5",
        "=",
        "9",
        "7",
        "-",
        "8",
        "0",
        "]",
        "o",
        "u",
        "[",
        "i",
        "p",
        "enter",
        "l",
        "j",
        "'",
        "k",
        ";",
        "\\",
        ",",
        "/",
        "n",
        "m",
        ".",
        "tab",
        "space",
        "\u{60}",
        "backspace",
    ];
    Some(match k {
        "escape" => 53,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        "delete" => 117,
        _ => table.iter().position(|&v| !v.is_empty() && v == k)? as u16,
    })
}
fn point_in_frame(size: (f32, f32), at: (f32, f32), w: u32, h: u32) -> Option<(u32, u32)> {
    let scale = (size.0 / w as f32).min(size.1 / h as f32);
    if scale <= 0. || !scale.is_finite() {
        return None;
    }
    let x = (at.0 - (size.0 - w as f32 * scale) * 0.5) / scale;
    let y = (at.1 - (size.1 - h as f32 * scale) * 0.5) / scale;
    (x >= 0. && y >= 0. && x < w as f32 && y < h as f32)
        .then(|| ((x.round() as u32).min(w - 1), (y.round() as u32).min(h - 1)))
}
fn ansi(color: vt100::Color) -> Option<Hsla> {
    let value = match color {
        vt100::Color::Default => return None,
        vt100::Color::Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
        vt100::Color::Idx(n @ 0..=15) => [
            0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xc0caf5,
            0x565f89, 0xff899c, 0xb9f27c, 0xffce84, 0x8db0ff, 0xd0a9ff, 0xa4e4ff, 0xffffff,
        ][n as usize],
        vt100::Color::Idx(n @ 16..=231) => {
            let v = n - 16;
            let c = |n: u8| if n == 0 { 0 } else { 55 + n * 40 };
            u32::from_be_bytes([0, c(v / 36), c(v / 6 % 6), c(v % 6)])
        }
        vt100::Color::Idx(n) => u32::from(8 + (n - 232) * 10) * 0x010101,
    };
    Some(gpui::rgb(value).into())
}
impl Console {
    fn send(&self, bytes: Vec<u8>) {
        if self.input.try_send(RemoteInput::Bytes(bytes)).is_err() {
            self.input.close();
        }
    }
    fn key(&self, key: &Keystroke) -> bool {
        if self.terminal {
            if let Some(bytes) = key_sequence(key) {
                self.send(bytes);
                return true;
            }
        } else if !key.modifiers.platform
            && let Some(code) = guest_key(&key.key)
            && let Some(press) = dt::dt_encode_key_event(code, true)
        {
            let m = &key.modifiers;
            let mask = dt::dt_macos_modifiers_to_xkb(m.shift, false, m.control, m.alt, false);
            self.send(dt::dt_encode_modifiers(mask, 0, 0, 0));
            if !self.held.borrow().contains(&code) {
                self.held.borrow_mut().push(code);
                self.send(press);
            }

            return true;
        }
        false
    }
    fn key_up(&self, code: u16) {
        if self.held.borrow().contains(&code) {
            self.held.borrow_mut().retain(|k| *k != code);
            if let Some(up) = dt::dt_encode_key_event(code, false) {
                self.send(up)
            }
            if self.held.borrow().is_empty() {
                self.send(dt::dt_encode_modifiers(0, 0, 0, 0))
            }
        }
    }
    fn release(&self) {
        if self.pressed.replace(false) {
            self.send(dt::dt_encode_pointer_button(272, false))
        }
        if self.right.replace(false) {
            self.send(dt::dt_encode_pointer_button(273, false))
        }
        let keys = self.held.borrow().clone();
        for code in keys {
            self.key_up(code)
        }
    }
    fn copy(&self, cx: &mut App) {
        let selected = self
            .text
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                self.selection
                    .is_none_or(|(a, b)| (a.min(b)..=a.max(b)).contains(i))
            })
            .map(|(_, line)| line.text.trim_end())
            .collect::<Vec<_>>()
            .join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string(selected))
    }
    fn paste(&self, cx: &App) {
        if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
            let clean = text.replace(['\x1b', '\0'], "");
            if !clean.is_empty() && clean.len() < 65536 {
                self.send(clean.into_bytes())
            }
        }
    }
    fn pointer(&self, at: Point<Pixels>) -> bool {
        if self.input.len() > 96 {
            return false;
        }
        let Some((_, w, h)) = self.frame.as_ref() else {
            return false;
        };
        let b = self.bounds.get();
        let local = at - b.origin;
        let Some((x, y)) = point_in_frame(
            (b.size.width.into(), b.size.height.into()),
            (local.x.into(), local.y.into()),
            *w,
            *h,
        ) else {
            return false;
        };
        self.send(dt::dt_encode_pointer_move(x, y, *w, *h));
        true
    }
    fn view(&self, cx: &Cx) -> Div {
        if let Some(error) = self.error {
            return card().child(muted(error));
        }
        let bounds = self.bounds.clone();
        let mut surface = div()
            .id("desktop-view")
            .relative()
            .bg(rgb(SIDE))
            .w_full()
            .h(px(350.))
            .overflow_hidden()
            .track_focus(&self.focus)
            .border_1()
            .border_color(rgb(if self.captured { BLUE } else { BORDER }))
            .rounded_md()
            .on_scroll(cx.listener(|s, e: &ScrollEvent, _, cx| {
                let Some(c) = s.console() else { return };
                let d = e.delta.pixel_delta(px(16.));
                if c.terminal {
                    let y = f32::from(d.y);
                    if y != 0. {
                        let _ = c.input.try_send(RemoteInput::Scroll(
                            (y / 16.).round().abs().max(1.) as i32 * y.signum() as i32,
                        ));
                    }
                } else if c.pointer(e.position) {
                    for (vertical, v) in [(true, d.y), (false, d.x)] {
                        let v = f32::from(v);
                        if v != 0. {
                            c.send(dt::dt_encode_pointer_scroll(vertical, (-v * 7.5) as i32))
                        }
                    }
                }
                cx.stop_propagation()
            }))
            .on_key_up(cx.listener(|s, e: &KeyUpEvent, _, _| {
                if let Some(c) = s.console()
                    && let Some(code) = guest_key(&e.keystroke.key)
                {
                    c.key_up(code)
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|s, e: &MouseDownEvent, w, cx| {
                    if let Some(c) = s.console()
                        && c.pointer(e.position)
                    {
                        w.focus(&c.focus, cx);
                        c.right.set(true);
                        c.send(dt::dt_encode_pointer_button(273, true))
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|s, _, _, _| s.release_right()),
            )
            .on_mouse_up_out(
                MouseButton::Right,
                cx.listener(|s, _, _, _| s.release_right()),
            )
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                if release_shortcut(&e.keystroke) {
                    w.blur(cx);
                    cx.stop_propagation();
                    return;
                }
                if let Some(c) = s.console()
                    && c.terminal
                    && e.keystroke.modifiers.platform
                {
                    match e.keystroke.key.as_str() {
                        "c" => c.copy(cx),
                        "v" => c.paste(cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                    return;
                }
                if let Some(c) = s.console()
                    && c.key(&e.keystroke)
                {
                    cx.stop_propagation()
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, e: &MouseDownEvent, w, cx| {
                    if let Some(c) = s.console() {
                        w.focus(&c.focus, cx);
                        if c.pointer(e.position) {
                            c.pressed.set(true);
                            c.send(dt::dt_encode_pointer_button(272, true))
                        }
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.release_pointer()),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.release_pointer()),
            )
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, _| {
                if let Some(c) = s.console() {
                    c.pointer(e.position);
                }
            }));
        if self.terminal {
            let dims = self.dimensions.clone();
            let input = self.input.clone();
            surface = surface.child(
                div().absolute().inset_0().child(
                    gpui::canvas(
                        move |b, _, _| {
                            let cols =
                                ((f32::from(b.size.width) - 18.) / 7.23).clamp(12., 320.) as u16;
                            let rows =
                                ((f32::from(b.size.height) - 18.) / 16.).clamp(4., 100.) as u16;
                            if dims.get() != (cols, rows)
                                && input.try_send(RemoteInput::Resize(cols, rows)).is_ok()
                            {
                                dims.set((cols, rows))
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                ),
            );
            let mut text = stack()
                .w_full()
                .font_family("Menlo")
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(rgb(TEXT));
            for (i, line) in self.text.iter().enumerate() {
                let mut row = div()
                    .relative()
                    .h(px(16.))
                    .whitespace_nowrap()
                    .child(StyledText::new(line.text.clone()).with_highlights(
                        line.spans.iter().map(|(range, fg, bg, bold)| {
                            (
                                range.clone(),
                                HighlightStyle {
                                    color: ansi(*fg),
                                    background_color: ansi(*bg),
                                    font_weight: bold.then_some(FontWeight::BOLD),
                                    ..Default::default()
                                },
                            )
                        }),
                    ))
                    .when(
                        self.selection
                            .is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&i)),
                        |v| v.bg(rgb(hig::SELECTED)),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                            if let Some(c) = s.hub.tools.pages.console.as_mut() {
                                let start = if e.modifiers.shift {
                                    c.selection.map_or(i, |v| v.0)
                                } else {
                                    i
                                };
                                c.selection = Some((start, i));
                                cx.notify()
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                        if e.pressed_button == Some(MouseButton::Left)
                            && let Some(c) = s.hub.tools.pages.console.as_mut()
                            && let Some((start, _)) = c.selection
                        {
                            c.selection = Some((start, i));
                            cx.notify()
                        }
                    }));
                if i == self.cursor.0 as usize {
                    row = row.child(
                        div()
                            .absolute()
                            .left(px(self.cursor.1 as f32 * 7.22))
                            .bottom_0()
                            .w(px(7.))
                            .h(px(2.))
                            .bg(rgb(BLUE)),
                    )
                }
                text = text.child(row)
            }
            surface = surface.overflow_x_scroll().p_2().child(text)
        } else if let Some((image, _, _)) = &self.frame {
            surface =
                surface
                    .child(
                        img(image.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                    .child(div().absolute().inset_0().child(
                        gpui::canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).size_full(),
                    ))
        } else {
            surface = surface.child(muted("Connecting…"))
        }
        stack().child(surface)
    }
}
impl Workspace {
    pub(in crate::shell) fn detach_console(&mut self) {
        if let Some(c) = self.hub.tools.pages.console.take() {
            c.release()
        }
    }
    fn console(&self) -> Option<&Console> {
        self.hub.tools.pages.console.as_ref()
    }
    fn release_right(&self) {
        if let Some(c) = self.console()
            && c.right.replace(false)
        {
            c.send(dt::dt_encode_pointer_button(273, false))
        }
    }
    fn release_pointer(&self) {
        if let Some(c) = self.console()
            && c.pressed.replace(false)
        {
            c.send(dt::dt_encode_pointer_button(272, false))
        }
    }
    fn chat_with_display(&mut self, frame: bool, w: &mut Window, cx: &mut Cx) {
        if self.route() != Some(Route::Page(Desktops)) {
            return;
        }
        let snapshot = if frame {
            self.console().and_then(|c| c.frame.clone())
        } else {
            None
        };
        let Some(console) = self.hub.tools.pages.console.take() else {
            return;
        };
        console.release();
        let other = self.nav.current();
        self.new_in_space(None, w, cx);
        let active = self.nav.current();
        self.hub.tools.pages.console = Some(console);
        self.split = Some(crate::shell::panes::Split {
            active,
            other,
            vertical: w.viewport_size().width < px(900.),
            reversed: false,
            zoom: false,
        });
        if let Some((image, width, height)) = snapshot {
            let editor = self.pages[active].editor.clone();
            self.pages[active].pasting += 1;
            let job = cx.background_spawn(async move {
                use image::ImageEncoder;
                let mut bytes = image.as_bytes(0)?.to_vec();
                for px in bytes.as_chunks_mut::<4>().0 {
                    px.swap(0, 2)
                }
                let mut png = Vec::new();
                image::codecs::png::PngEncoder::new(&mut png)
                    .write_image(&bytes, width, height, image::ExtendedColorType::Rgba8)
                    .ok()?;
                crate::live::Attachment::pasted(png).ok()
            });
            cx.spawn(async move |s, cx| {
                let result = job.await;
                let _ = s.update(cx, |s, cx| {
                    if let Some(d) = s.pages.get_mut(active)
                        && d.editor == editor
                    {
                        d.pasting = d.pasting.saturating_sub(1);
                        if let Some(image) = result
                            && d.options.files.len() < 5
                        {
                            d.options.files.push(image)
                        } else {
                            d.notice = Some("Could not attach the frame.".into())
                        }
                        cx.notify()
                    }
                });
            })
            .detach()
        }
        cx.notify()
    }
    fn connect_console(&mut self, terminal: bool, w: &mut Window, cx: &mut Cx) {
        let id = self.selected(Desktops);
        let Some(client) = &self.client else { return };
        if !valid(id) {
            return;
        }
        let (input, rx) = client.console(id.into(), terminal);
        self.detach_console();
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        let connection = focus.clone();
        let task = cx.spawn_in(w, async move |this, cx| {
            while let Ok(frame) = rx.recv().await {
                if this
                    .update_in(cx, |s, _, cx| {
                        if let Some(c) = &mut s.hub.tools.pages.console
                            && c.focus == connection
                        {
                            c.connected = frame.is_ok();
                            match frame {
                                Ok(Output::Terminal(text, cursor)) => {
                                    c.text = text;
                                    c.cursor = cursor;
                                }
                                Ok(Output::Screen(data)) => {
                                    let (w, h) = data.dimensions();
                                    c.frame = Some((
                                        Arc::new(RenderImage::new(vec![image::Frame::new(data)])),
                                        w,
                                        h,
                                    ));
                                }
                                Err(e) => c.error = Some(e),
                            }
                            cx.notify()
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
            let _ = this.update_in(cx, |s, _, cx| {
                if let Some(c) = &mut s.hub.tools.pages.console
                    && c.focus == connection
                {
                    c.connected = false;
                    c.error.get_or_insert(
                        "Connection closed. Select Display or Terminal to reconnect.",
                    );
                    cx.notify();
                }
            });
        });
        let blur = cx.on_blur(&focus, w, |s, _, cx| {
            if let Some(c) = &mut s.hub.tools.pages.console {
                c.release();
                c.captured = false;
                cx.notify()
            }
        });
        let on_focus = cx.on_focus(&focus, w, |s, _, cx| {
            if let Some(c) = &mut s.hub.tools.pages.console {
                c.captured = true;
                cx.notify()
            }
        });
        self.hub.tools.pages.console = Some(Console {
            dimensions: Default::default(),
            selection: None,
            held: Default::default(),
            right: Cell::new(false),
            audio: false,
            _blur: blur,
            _focus: on_focus,
            captured: true,
            connected: false,
            input,
            focus,
            bounds: Default::default(),
            pressed: Cell::new(false),
            terminal,
            frame: None,
            text: vec![],
            cursor: (0, 0),
            error: None,
            _task: task,
        });
        cx.notify()
    }
    pub(super) fn console_actions(&self, mut r: Div, cx: &Cx) -> Div {
        if self.console().is_some() {
            r = r.child(link("split-display", "Chat alongside", cx, |s, w, cx| {
                s.chat_with_display(false, w, cx)
            }));
            r = r.child(link("detach", "Disconnect", cx, |s, _, cx| {
                s.detach_console();
                cx.notify()
            }));
        }
        r
    }
    pub(super) fn console_panel(&self, cx: &Cx) -> Div {
        let mut tabs = row().flex_wrap();
        for (terminal, label) in [(false, "Display"), (true, "Terminal")] {
            let current = self
                .console()
                .is_some_and(|c| c.terminal == terminal && c.error.is_none());
            tabs = tabs.child(
                link(label, label, cx, move |s, w, cx| {
                    s.connect_console(terminal, w, cx)
                })
                .when(current, |b| b.bg(rgb(hig::RAISED)).text_color(rgb(TEXT)))
                .disabled(self.client.is_none() || current),
            )
        }
        tabs = tabs.child(link(
            "vm-terminal-tab",
            "Open in Terminal",
            cx,
            |ws, w, cx| {
                let id = ws.selected(Desktops).to_owned();
                ws.terminal_picker(id, w, cx);
            },
        ));
        if let Some(c) = self.console() {
            let mut bar = row().flex_wrap();
            tabs = tabs
                .child(if c.error.is_some() {
                    meta("Disconnected").text_color(rgb(RED))
                } else if c.connected {
                    meta("✓ Connected").text_color(rgb(GREEN))
                } else {
                    meta("Connecting…")
                })
                .child(div().flex_1())
                .child(meta("Disconnect leaves the desktop running."));
            if c.terminal {
                bar = bar
                    .child(link(
                        "copy-output",
                        if c.selection.is_some() {
                            "Copy selection"
                        } else {
                            "Copy screen"
                        },
                        cx,
                        |s, _, cx| {
                            if let Some(c) = s.console() {
                                c.copy(cx)
                            }
                        },
                    ))
                    .child(link(
                        "paste-terminal",
                        "Paste from computer",
                        cx,
                        |s, w, cx| {
                            if let Some(c) = s.console() {
                                w.focus(&c.focus, cx);
                                c.paste(cx)
                            }
                        },
                    ))
                    .child(link("live-output", "Latest", cx, |s, _, cx| {
                        if let Some(c) = s.hub.tools.pages.console.as_mut() {
                            c.selection = None;
                            let _ = c.input.try_send(RemoteInput::Scroll(-4000));
                            cx.notify()
                        }
                    }));
            } else {
                bar = bar
                    .when(cfg!(target_os = "macos"), |v| {
                        v.child(link(
                            "toggle-sound",
                            if c.audio { "Mute" } else { "Enable audio" },
                            cx,
                            |s, _, cx| {
                                if let Some(c) = s.hub.tools.pages.console.as_mut()
                                    && c.input.try_send(RemoteInput::Audio(!c.audio)).is_ok()
                                {
                                    c.audio = !c.audio;
                                    cx.notify()
                                }
                            },
                        ))
                    })
                    .child(
                        link("share-frame", "Draft with frame", cx, |s, w, cx| {
                            s.chat_with_display(true, w, cx)
                        })
                        .disabled(c.frame.is_none()),
                    );
            }
            let guest = title(self.hub.data("Desktop"));
            let keys = row()
                .flex_wrap()
                .px_3()
                .py_2()
                .bg(rgb(if c.captured { hig::SELECTED } else { SURFACE }))
                .child(hig::icon(Glyph::SquareTerminal, BLUE, 16.))
                .child(
                    label(if c.captured {
                        format!("Keyboard input goes to {guest}")
                    } else {
                        format!("Keyboard released from {guest}")
                    })
                    .flex_1()
                    .min_w(px(154.)),
                )
                .when(c.captured, |r| r.child(meta("Ctrl + Alt + G")))
                .child(link(
                    "release-keys",
                    if c.captured {
                        "Release keyboard"
                    } else {
                        "Focus guest"
                    },
                    cx,
                    |s, w, cx| {
                        if let Some(c) = s.console() {
                            if c.captured {
                                w.blur(cx)
                            } else {
                                w.focus(&c.focus, cx)
                            }
                        }
                    },
                ));
            stack().gap_2().child(tabs).child(
                panel()
                    .when(c.captured, |v| v.border_color(rgb(BLUE)))
                    .overflow_hidden()
                    .when(c.error.is_none(), |d| d.child(keys))
                    .child(c.view(cx))
                    .child(bar.px_2().py_1().when(c.terminal, |b| {
                        b.child(meta("Clipboard shared only on copy or paste"))
                    })),
            )
        } else {
            stack().gap_2().child(tabs).child(meta(
                "Display and Terminal connect to the guest. Manage local VMs in Virtual Machines.",
            ))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_chord_does_not_intercept_guest_escape() {
        assert!(release_shortcut(&Keystroke::parse("ctrl-alt-g").unwrap()));
        for key in ["escape", "ctrl-g", "alt-g", "ctrl-alt-shift-g"] {
            assert!(!release_shortcut(&Keystroke::parse(key).unwrap()));
        }
    }
    #[test]
    fn terminal_input_keeps_unicode_and_reserves_platform_shortcuts() {
        let mut key = Keystroke::parse("a").unwrap();
        key.key_char = Some("é".into());
        assert_eq!(key_sequence(&key).unwrap(), "é".as_bytes());
        key.modifiers.platform = true;
        assert_eq!(key_sequence(&key), None);
        assert_eq!(
            key_sequence(&Keystroke::parse("ctrl-c").unwrap()),
            Some(vec![3])
        );
    }
    #[test]
    fn letterbox_is_not_part_of_guest_display() {
        assert_eq!(
            point_in_frame((600., 400.), (300., 200.), 1000, 500),
            Some((500, 250))
        );
        assert!(point_in_frame((600., 400.), (300., 25.), 1000, 500).is_none());
        assert!(point_in_frame((0., 0.), (1., 2.), 1000, 500).is_none());
    }
}

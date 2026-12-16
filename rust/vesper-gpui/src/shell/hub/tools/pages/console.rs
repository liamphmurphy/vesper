use super::*;
use crate::live::console::{COLS, Output};
use crate::shell::style as hig;
use std::{cell::Cell, rc::Rc, sync::Arc};
use vesper_client_workbenches::engineering::tools::desktop_viewer as dt;

pub(super) struct Console {
    input: async_channel::Sender<Vec<u8>>,
    focus: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    pressed: Cell<bool>,
    terminal: bool,
    frame: Option<(Arc<RenderImage>, u32, u32)>,
    text: Vec<String>,
    cursor: (u16, u16),
    error: Option<&'static str>,
    _task: Task<()>,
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
impl Console {
    fn send(&self, bytes: Vec<u8>) {
        if self.input.try_send(bytes).is_err() {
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
            && let (Some(press), Some(release)) = (
                dt::dt_encode_key_event(code, true),
                dt::dt_encode_key_event(code, false),
            )
        {
            let m = &key.modifiers;
            let mask = dt::dt_macos_modifiers_to_xkb(m.shift, false, m.control, m.alt, false);
            self.send(dt::dt_encode_modifiers(mask, 0, 0, 0));
            self.send(press);
            self.send(release);
            self.send(dt::dt_encode_modifiers(0, 0, 0, 0));
            return true;
        }
        false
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
            .bg(rgb(hig::SUNKEN))
            .w_full()
            .h(px(422.))
            .overflow_hidden()
            .track_focus(&self.focus)
            .border_1()
            .border_color(rgb(BORDER))
            .rounded_md()
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| {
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
            let mut text = stack()
                .w(px(COLS as f32 * 7.8))
                .font_family("Menlo")
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(rgb(TEXT));
            for (i, line) in self.text.iter().enumerate() {
                let mut row = div()
                    .relative()
                    .h(px(16.))
                    .whitespace_nowrap()
                    .child(line.clone());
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
        self.release_pointer();
        self.hub.tools.pages.console = None;
    }
    fn console(&self) -> Option<&Console> {
        self.hub.tools.pages.console.as_ref()
    }
    fn release_pointer(&self) {
        if let Some(c) = self.console()
            && c.pressed.replace(false)
        {
            c.send(dt::dt_encode_pointer_button(272, false))
        }
    }
    fn connect_console(&mut self, terminal: bool, w: &mut Window, cx: &mut Cx) {
        let id = self.selected(Desktops);
        let Some(client) = &self.client else { return };
        if !valid(id) {
            return;
        }
        let (input, rx) = client.console(id.into(), terminal);
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        let task = cx.spawn_in(w, async move |this, cx| {
            while let Ok(frame) = rx.recv().await {
                if this
                    .update_in(cx, |s, _, cx| {
                        if let Some(c) = &mut s.hub.tools.pages.console {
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
        });
        self.hub.tools.pages.console = Some(Console {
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
    pub(super) fn console_panel(&self, cx: &Cx) -> Div {
        let mut bar = row().flex_wrap();
        for (terminal, label) in [(false, "Display"), (true, "Terminal")] {
            bar = bar.child(
                link(label, label, cx, move |s, w, cx| {
                    s.connect_console(terminal, w, cx)
                })
                .disabled(self.client.is_none()),
            )
        }
        if let Some(c) = self.console() {
            bar = bar.child(link("detach", "Disconnect", cx, |s, _, cx| {
                s.detach_console();
                cx.notify()
            }));
            stack()
                .gap_2()
                .child(bar)
                .child(c.view(cx))
                .child(muted("Disconnect leaves the desktop running."))
        } else {
            stack().gap_2().child(muted("Remote session · Display and Terminal connect to the guest. Manage local VMs separately in Virtual Machines.")).child(bar)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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

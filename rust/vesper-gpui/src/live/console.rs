//! Display and PTY connections are owned by the visible client pane. Closing
//! that pane drops its channels and socket without changing the VM lifecycle.
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use vesper_client_workbenches::engineering::tools::desktop_viewer as dt;
pub const COLS: u16 = 88;
pub const ROWS: u16 = 25;

pub enum Input {
    Bytes(Vec<u8>),
    Resize(u16, u16),
    Scroll(i32),
    Audio(bool),
}
pub struct TerminalRow {
    pub text: String,
    pub spans: Vec<(std::ops::Range<usize>, vt100::Color, vt100::Color, bool)>,
}
fn terminal_row(screen: &vt100::Screen, row: u16) -> TerminalRow {
    let mut line = TerminalRow {
        text: String::new(),
        spans: vec![],
    };
    for col in 0..screen.size().1 {
        let Some(cell) = screen.cell(row, col) else {
            continue;
        };
        if cell.is_wide_continuation() {
            continue;
        }
        let start = line.text.len();
        let s = cell.contents();
        line.text.push_str(if s.is_empty() { " " } else { s });
        let (mut fg, mut bg) = (cell.fgcolor(), cell.bgcolor());
        if cell.inverse() {
            std::mem::swap(&mut fg, &mut bg)
        }
        let bold = cell.bold();
        if let Some((range, a, b, c)) = line.spans.last_mut()
            && (*a, *b, *c) == (fg, bg, bold)
        {
            range.end = line.text.len();
        } else {
            line.spans.push((start..line.text.len(), fg, bg, bold))
        }
    }
    line
}

#[cfg(target_os = "macos")]
fn audio_pipe() -> std::sync::mpsc::SyncSender<Vec<u8>> {
    use std::io::Write;
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(6);
    std::thread::spawn(move || {
        let Ok(path) = std::env::current_exe() else {
            return;
        };
        let Ok(mut child) = std::process::Command::new(path.with_file_name("VesperReader"))
            .args(["Desktop", "--desktop-audio"])
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .spawn()
        else {
            return;
        };
        if let Some(mut pipe) = child.stdin.take() {
            for packet in rx {
                if pipe.write_all(&packet).is_err() {
                    break;
                }
            }
        }
        let _ = child.wait();
    });
    tx
}

pub enum Output {
    Screen(image::RgbaImage),
    Terminal(Vec<TerminalRow>, (u16, u16)),
}
pub struct Connection {
    id: String,
    terminal: bool,
    input: Receiver<Input>,
    output: Sender<Result<Output>>,
}
impl Client {
    pub fn console(&self, id: String, terminal: bool) -> (Sender<Input>, Receiver<Result<Output>>) {
        let (tx, input) = async_channel::bounded(128);
        let (output, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::Console(Connection {
            id,
            terminal,
            input,
            output,
        }));
        (tx, rx)
    }
}
fn endpoint(base: &str, id: &str, terminal: bool) -> Option<url::Url> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return None;
    }
    let url = if terminal {
        dt::dt_pty_ws_url(base.into(), id.into(), COLS, ROWS)
    } else {
        dt::dt_stream_ws_url(base.into(), id.into())
    }?;
    url::Url::parse(&url).ok()
}
struct Decoder {
    desktop: std::sync::Arc<dt::DtDesktopDecoder>,
    pty: Option<vt100::Parser>,
    dirty: bool,
    #[cfg(target_os = "macos")]
    audio: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
}
impl Decoder {
    fn new(terminal: bool) -> Self {
        Self {
            desktop: dt::DtDesktopDecoder::new(),
            pty: terminal.then(|| vt100::Parser::new(ROWS, COLS, 4000)),
            dirty: false,
            #[cfg(target_os = "macos")]
            audio: None,
        }
    }
    fn receive(&mut self, bytes: &[u8]) -> Result<()> {
        if let Some(p) = &mut self.pty {
            p.process(bytes);
            self.dirty = true;
        } else {
            match self
                .desktop
                .apply_server_frame(bytes.to_vec())
                .map_err(|_| "Invalid desktop frame")?
            {
                dt::DtServerEvent::FrameUpdated { .. } => self.dirty = true,
                #[cfg(target_os = "macos")]
                dt::DtServerEvent::AudioPacket {
                    sample_rate,
                    channels,
                    codec: 1,
                    data,
                    ..
                } => {
                    if let Some(tx) = &self.audio
                        && data.len() <= 262144
                    {
                        let mut packet = sample_rate.to_be_bytes().to_vec();
                        packet.push(channels);
                        packet.extend((data.len() as u32).to_be_bytes());
                        packet.extend(data);
                        if let Err(std::sync::mpsc::TrySendError::Disconnected(_)) =
                            tx.try_send(packet)
                        {
                            self.audio = None;
                        }
                    }
                }
                dt::DtServerEvent::ErrorNotice { .. } => return Err("Desktop unavailable"),
                _ => {}
            }
        }
        Ok(())
    }
    fn take(&mut self) -> Option<Output> {
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        if let Some(p) = &self.pty {
            let screen = p.screen();
            return Some(Output::Terminal(
                (0..screen.size().0)
                    .map(|i| terminal_row(screen, i))
                    .collect(),
                if screen.scrollback() == 0 && !screen.hide_cursor() {
                    screen.cursor_position()
                } else {
                    (u16::MAX, 0)
                },
            ));
        }
        let (w, h) = (
            self.desktop.framebuffer_width(),
            self.desktop.framebuffer_height(),
        );
        let bytes = self.desktop.copy_region_bgra(0, 0, w, h);
        image::RgbaImage::from_raw(w, h, bytes).map(Output::Screen)
    }
}
impl Connection {
    pub(super) async fn run(self, app: &VesperAppRuntime) {
        let error = tokio::select! {
        _=self.output.closed()=>return,
        res=self.stream(app)=>res.err().unwrap_or("Disconnected. Reconnect to resume."),
        };
        let _ = self.output.send(Err(error)).await;
    }
    async fn stream(&self, app: &VesperAppRuntime) -> Result<()> {
        let http = app.http();
        let url =
            endpoint(http.base_url(), &self.id, self.terminal).ok_or("Invalid desktop address")?;
        let req = vesper_transport::ws::build_ws_request(&url, http.auth())
            .map_err(|_| "Cannot prepare desktop session")?;
        let (mut socket, _) = timeout(Duration::from_secs(15), connect_async(req))
            .await
            .map_err(|_| "Connection timed out")?
            .map_err(|_| "Cannot attach to this desktop")?;
        let mut decoder = Decoder::new(self.terminal);
        if !self.terminal {
            let hello = dt::dt_encode_client_hello_with_options(
                1440,
                900,
                100,
                1,
                cfg!(target_os = "macos"),
            );
            socket
                .send(Message::Binary(hello.into()))
                .await
                .map_err(|_| "Cannot negotiate desktop display")?;
        }
        let mut timer = tokio::time::interval(Duration::from_millis(33));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
            msg=socket.next()=>match msg{
            Some(Ok(Message::Binary(data)))=>decoder.receive(&data)?,
            Some(Ok(Message::Text(data))) if self.terminal=>decoder.receive(data.as_bytes())?,
            Some(Ok(Message::Close(_)))|None|Some(Err(_))=>return Ok(()),
            _=>{}
            },
            input=self.input.recv()=>{
            let Ok(input)=input else{return Ok(())};
            let msg=match input{
             Input::Bytes(data)=>{
              if let Some(parser)=decoder.pty.as_mut(){parser.screen_mut().set_scrollback(0);decoder.dirty=true}
              Message::Binary(data.into())
             },
             Input::Resize(cols,rows)=>{
                let Some(p)=decoder.pty.as_mut()else{continue};
                p.screen_mut().set_size(rows,cols);decoder.dirty=true;
                Message::Text(vesper_client_workbenches::engineering::tools::dev_terminal::resize_message(cols.into(),rows.into()).into())
             },
             Input::Scroll(delta)=>{
                if let Some(p)=decoder.pty.as_mut(){
                  let at=p.screen().scrollback().saturating_add_signed(delta as isize);
                  p.screen_mut().set_scrollback(at);decoder.dirty=true;
                }
                continue
             },
             Input::Audio(enabled)=>{
                #[cfg(target_os="macos")]
                {decoder.audio=enabled.then(audio_pipe);}
                #[cfg(not(target_os="macos"))]
                let _=enabled;
                continue
             }
            };
            socket.send(msg).await.map_err(|_|"Disconnected while sending input")?;
            },
            _=timer.tick(),if decoder.dirty=>{
            if !self.output.is_full() && let Some(frame)=decoder.take(){let _=self.output.try_send(Ok(frame));}
            }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_handles_fragmented_unicode_and_control_sequences() {
        let mut d = Decoder::new(true);
        for b in "one\r\ntwo\r\x1b[2K日本".as_bytes() {
            d.receive(&[*b]).unwrap()
        }
        let Some(Output::Terminal(lines, position)) = d.take() else {
            panic!()
        };
        assert_eq!(lines[1].text.trim_end(), "日本");
        assert_eq!(position, (1, 4));
        assert!(d.take().is_none())
    }
    #[test]
    fn terminal_history_survives_resize_with_colors() {
        let mut decoder = Decoder::new(true);
        let parser = decoder.pty.as_mut().unwrap();
        parser.screen_mut().set_size(3, 40);
        parser.process(b"\x1b[31;1mred\x1b[0m\r\nsecond\r\nthird\r\nfourth");
        parser.screen_mut().set_scrollback(1);
        let first = terminal_row(parser.screen(), 0);
        assert_eq!(first.text.trim(), "red");
        assert_eq!(first.spans[0].1, vt100::Color::Idx(1));
        assert!(first.spans[0].3)
    }
    #[test]
    fn sockets_cannot_follow_an_external_desktop_id() {
        let base = "https://example.com";
        assert!(endpoint(base, "../other", false).is_none());
        assert!(endpoint(base, "a?x", true).is_none());
        assert_eq!(
            endpoint(base, "dev-1", true).unwrap().as_str(),
            "wss://example.com/api/v1/desktops/dev-1/pty?cols=88&rows=25"
        );
        assert_eq!(endpoint(base, "dev-1", false).unwrap().scheme(), "wss");
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    // A disposable WebSocket peer drives both real transport paths. The test
    // never starts a VM, executes a command, or accesses a saved session.
    #[tokio::test]
    async fn attach_read_type_and_detach() {
        for terminal in [true, false] {
            timeout(Duration::from_secs(5), async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let http = VesperHttpClient::new(
                    format!("http://{}", listener.local_addr().unwrap()),
                    None,
                )
                .unwrap();
                let app =
                    VesperAppRuntime::with_in_memory_stores(http, Default::default()).unwrap();
                let (output, rx) = async_channel::bounded(1);
                let (tx, input) = async_channel::bounded(8);
                let connection = Connection {
                    id: "fixture".into(),
                    terminal,
                    input,
                    output,
                };
                let peer = async {
                    let (tcp, _) = listener.accept().await.unwrap();
                    let mut socket = tokio_tungstenite::accept_async(tcp).await.unwrap();
                    if terminal {
                        socket
                            .send(Message::Binary(b"Hello".to_vec().into()))
                            .await
                            .unwrap()
                    } else {
                        let msg = socket.next().await.unwrap().unwrap().into_data();
                        assert_eq!(msg[0], 0x81);
                        let hello = vec![
                            1, 0, 0, 0, 0, 18, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 100, 0, 0, 0, 0, 0,
                            1,
                        ];
                        socket.send(Message::Binary(hello.into())).await.unwrap();
                        let mut tile = vec![2, 0, 0, 0, 0, 60];
                        tile.extend([0u8; 16]);
                        for word in [1u32, 1, 0x00640001, 0, 0, 1, 1, 4, 0, 4] {
                            tile.extend(word.to_be_bytes())
                        }
                        tile.extend([42, 55, 66, 255]);
                        socket.send(Message::Binary(tile.into())).await.unwrap()
                    }
                    assert_eq!(&socket.next().await.unwrap().unwrap().into_data()[..], b"A");
                };
                let ui = async move {
                    match rx.recv().await.unwrap().unwrap() {
                        Output::Terminal(rows, _) => {
                            assert!(terminal);
                            assert_eq!(rows[0].text.trim_end(), "Hello")
                        }
                        Output::Screen(frame) => {
                            assert!(!terminal);
                            assert_eq!(frame.as_raw(), &[42, 55, 66, 255])
                        }
                    }
                    tx.send(Input::Bytes(vec![65])).await.unwrap();
                    assert!(rx.recv().await.unwrap().is_err());
                };
                tokio::join!(peer, ui, connection.run(&app));
            })
            .await
            .unwrap()
        }
    }
}

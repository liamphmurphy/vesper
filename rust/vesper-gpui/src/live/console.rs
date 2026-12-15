//! Display and PTY connections are owned by the visible client pane. Closing
//! that pane drops its channels and socket without changing the VM lifecycle.
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use vesper_client_workbenches::engineering::tools::desktop_viewer as dt;
pub const COLS: u16 = 88;
pub const ROWS: u16 = 25;

pub enum Output {
    Screen(image::RgbaImage),
    Terminal(Vec<String>, (u16, u16)),
}
pub struct Connection {
    id: String,
    terminal: bool,
    input: Receiver<Vec<u8>>,
    output: Sender<Result<Output>>,
}
impl Client {
    pub fn console(
        &self,
        id: String,
        terminal: bool,
    ) -> (Sender<Vec<u8>>, Receiver<Result<Output>>) {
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
}
impl Decoder {
    fn new(terminal: bool) -> Self {
        Self {
            desktop: dt::DtDesktopDecoder::new(),
            pty: terminal.then(|| vt100::Parser::new(ROWS, COLS, 0)),
            dirty: false,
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
                screen.rows(0, COLS).collect(),
                screen.cursor_position(),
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
            let hello = dt::dt_encode_client_hello_with_options(1440, 900, 100, 1, false);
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
            socket.send(Message::Binary(input.into())).await.map_err(|_|"Disconnected while sending input")?;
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
        assert_eq!(lines[1], "日本");
        assert_eq!(position, (1, 4));
        assert!(d.take().is_none())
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
                            assert_eq!(rows[0], "Hello")
                        }
                        Output::Screen(frame) => {
                            assert!(!terminal);
                            assert_eq!(frame.as_raw(), &[42, 55, 66, 255])
                        }
                    }
                    tx.send(vec![65]).await.unwrap();
                    assert!(rx.recv().await.unwrap().is_err());
                };
                tokio::join!(peer, ui, connection.run(&app));
            })
            .await
            .unwrap()
        }
    }
}

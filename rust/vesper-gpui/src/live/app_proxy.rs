//! Only the workspace transport authenticates proxy calls. The app supplies
//! a query value, never the host, request path, headers or approval bit.
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use vesper_transport::ws::{build_ws_request, http_to_ws_url};

pub enum Command {
    Text(String),
    Close(i64, String),
}
pub(super) enum Proxy {
    Image(String, String, bool, Sender<Result<Vec<u8>>>),
    Socket(
        String,
        String,
        Vec<String>,
        bool,
        Receiver<Command>,
        Sender<Value>,
    ),
}
impl Client {
    pub fn proxy_image(
        &self,
        slug: String,
        url: String,
        approved: bool,
    ) -> Receiver<Result<Vec<u8>>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self
            .0
            .try_send(Work::AppProxy(Proxy::Image(slug, url, approved, tx)));
        rx
    }
    pub fn proxy_socket(
        &self,
        slug: String,
        url: String,
        protocols: Vec<String>,
        approved: bool,
    ) -> (Sender<Command>, Receiver<Value>) {
        let (tx, input) = async_channel::bounded(32);
        let (output, rx) = async_channel::bounded(32);
        let _ = self.0.try_send(Work::AppProxy(Proxy::Socket(
            slug, url, protocols, approved, input, output,
        )));
        (tx, rx)
    }
}
fn endpoint(base: &str, slug: &str, url: &str, approved: bool, socket: bool) -> Result<url::Url> {
    let mut target = url::Url::parse(base).map_err(|_| "Invalid server")?;
    if slug.is_empty()
        || !slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("Invalid app");
    }
    target.set_path(&format!(
        "/api/v1/custom-apps/{slug}/{}",
        if socket { "ws" } else { "image" }
    ));
    target.set_query(None);
    target.query_pairs_mut().append_pair("url", url);
    if approved {
        target.query_pairs_mut().append_pair("approved", "true");
    }
    Ok(target)
}
impl Proxy {
    pub(super) async fn run(self, app: &VesperAppRuntime) {
        let base = app.http().base_url();
        match self {
            Self::Image(slug, url, approved, reply) => {
                let result = match endpoint(base, &slug, &url, approved, false) {
                    Ok(target) => timeout(
                        Duration::from_secs(30),
                        network::download_asset(app, target.to_string()),
                    )
                    .await
                    .unwrap_or(Err("Image timed out")),
                    Err(e) => Err(e),
                };
                let _ = reply.send(result).await;
            }
            Self::Socket(slug, url, protocols, approved, input, output) => {
                let Ok(mut target) = endpoint(base, &slug, &url, approved, true) else {
                    return;
                };
                if !protocols.is_empty() {
                    target
                        .query_pairs_mut()
                        .append_pair("protocols", &protocols.join(","));
                }
                let result = tokio::select! {
                    _=output.closed()=>return,
                    r=socket(app,target,input,&output)=>r,
                };
                if result.is_err() {
                    let _ = output
                        .send(json!({"event":"error","message":"WebSocket connection failed"}))
                        .await;
                    let _ = output
                        .send(json!({"event":"close","code":1006,"wasClean":false}))
                        .await;
                }
            }
        }
    }
}
async fn socket(
    app: &VesperAppRuntime,
    target: url::Url,
    input: Receiver<Command>,
    output: &Sender<Value>,
) -> Result<()> {
    let ws = http_to_ws_url(target.as_str()).map_err(|_| "Invalid proxy")?;
    let req = build_ws_request(&ws, app.http().auth()).map_err(|_| "Invalid session")?;
    let (mut socket, _) = timeout(Duration::from_secs(15), connect_async(req))
        .await
        .map_err(|_| "Timed out")?
        .map_err(|_| "Connection refused")?;
    let send = |v| async move { output.send(v).await.map_err(|_| "Closed") };
    send(json!({"event":"open","protocol":""})).await?;
    loop {
        tokio::select! {
            incoming=socket.next()=>{
                let data=match incoming{
                    Some(Ok(Message::Text(t)))=>t.to_string(),
                    Some(Ok(Message::Binary(b)))=>String::from_utf8_lossy(&b).into_owned(),
                    Some(Ok(Message::Close(frame)))=>{
                        let (code,reason)=frame.map(|f|(u16::from(f.code),f.reason.to_string())).unwrap_or_default();
                        return send(json!({"event":"close","code":code,"reason":reason,"wasClean":true})).await;
                    }
                    Some(Ok(_))=>continue,
                    _=>return Err("Disconnected")
                };
                send(json!({"event":"message","data":data})).await?;
            }
            cmd=input.recv()=>match cmd{
                Ok(Command::Text(s))=>socket.send(Message::Text(s.into())).await.map_err(|_|"Send failed")?,
                Ok(Command::Close(code,reason))=>{
                    use tokio_tungstenite::tungstenite::protocol::CloseFrame;
                    let code=if (3000..5000).contains(&code){code as u16}else{1000};
                    let reason=if reason.len()<=123{reason}else{String::new()};
                    socket.close(Some(CloseFrame{code:code.into(),reason:reason.clone().into()})).await.map_err(|_|"Close failed")?;
                    return send(json!({"event":"close","code":code,"reason":reason,"wasClean":true})).await;
                }
                Err(_)=>return Ok(())
            }
        }
    }
}
#[test]
fn remote_url_cannot_change_the_server_or_grant_approval() {
    let u = endpoint(
        "https://example.org",
        "charts",
        "https://example.com/?a=1&approved=true",
        false,
        false,
    )
    .unwrap();
    assert_eq!(u.host_str(), Some("example.org"));
    assert_eq!(u.query_pairs().count(), 1);
    assert!(endpoint("https://example.org", "../other", "", true, true).is_err());
}

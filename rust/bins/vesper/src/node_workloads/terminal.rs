//! A terminal connection owns its guest process until disconnect or Stop.
use std::time::Duration;

use super::*;
use axum::{
    Router,
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use vesper_runner::engine::backend::ExecSpec;

/// Concurrent shells one workload serves.
const MAX_SESSIONS: usize = 4;
/// How long to wait for a killed shell to be reaped before giving up on it.
const REAP_TIMEOUT: Duration = Duration::from_secs(5);

/// Bounds the shells one workload hosts; a permit is held for the life of a session.
#[derive(Clone)]
struct SessionLimit(Arc<Semaphore>);

impl SessionLimit {
    fn new(max: usize) -> Self {
        Self(Arc::new(Semaphore::new(max)))
    }

    fn try_acquire(&self) -> Option<OwnedSemaphorePermit> {
        self.0.clone().try_acquire_owned().ok()
    }
}

pub(super) fn router(
    handler: MicroVmWorkloadHandler,
    workspace: Uuid,
    run: String,
    token: String,
    cancel: CancellationToken,
) -> Router {
    let limit = SessionLimit::new(MAX_SESSIONS);
    Router::new().route(
        "/",
        get(move |headers: HeaderMap, ws: WebSocketUpgrade| async move {
            if headers
                .get("x-vesper-workload")
                .and_then(|h| h.to_str().ok())
                != Some(token.as_str())
                || cancel.is_cancelled()
            {
                return StatusCode::FORBIDDEN.into_response();
            }
            let Some(permit) = limit.try_acquire() else {
                return StatusCode::TOO_MANY_REQUESTS.into_response();
            };
            let interactive = headers.get("x-vesper-turn-pty").is_some_and(|v| v == "1");
            ws.on_upgrade(move |socket| async move {
                session(handler, workspace, run, cancel, socket, interactive).await;
                drop(permit);
            })
        }),
    )
}

async fn session(
    handler: MicroVmWorkloadHandler,
    workspace: Uuid,
    run: String,
    cancel: CancellationToken,
    mut ws: WebSocket,
    interactive: bool,
) {
    let (mut env, networks) = handler.environment(&workspace.to_string(), &run).await;
    let argv = if interactive {
        env.insert("TERM".into(), "xterm-256color".into());
        vec!["sh".into(), "-il".into()]
    } else {
        vec!["sh".into(),"-c".into(),"if command -v script >/dev/null; then exec script -qec 'exec sh -i' /dev/null; else exec sh -i; fi".into()]
    };
    let spec = ExecSpec {
        name: "dev-session".into(),
        argv,
        env,
        networks,
        ..Default::default()
    };
    let result = if interactive {
        handler.mv.start_terminal(&cancel, &run, spec).await
    } else {
        handler.mv.start_process(&cancel, &run, spec).await
    };
    let Ok(proc) = result else {
        let _ = ws.send(Message::Close(None)).await;
        return;
    };
    if let (Some(mut input), Some(mut output), Some(mut errors)) =
        (proc.take_stdin(), proc.take_stdout(), proc.take_stderr())
    {
        let mut buf = [0; 8192];
        let mut err = [0; 4096];
        let mut stderr_open = true;
        let pump = async {
            loop {
                tokio::select! {
                    msg=ws.recv()=>match msg{
                        Some(Ok(Message::Binary(b)))=>if input.write_all(&b).await.is_err(){break},
                        Some(Ok(Message::Text(t))) if interactive=>{
                            let Some((cols,rows))=resize(&t) else{break;};
                            if proc.resize_pty(cols,rows).await.is_err(){break;}
                        },
                        Some(Ok(Message::Text(t)))=>if input.write_all(t.as_bytes()).await.is_err(){break},
                        Some(Ok(Message::Ping(_) | Message::Pong(_)))=>{},
                        _=>break,
                    },
                    n=output.read(&mut buf)=>match n{
                        Ok(n) if n>0=>if !send(&mut ws,&buf[..n]).await{break},
                        // The shell's stdout closing is the shell exiting.
                        _=>break,
                    },
                    // Stderr closing alone (a pty merges it into stdout) must not end the session.
                    n=errors.read(&mut err),if stderr_open=>match n{
                        Ok(n) if n>0=>if !send(&mut ws,&err[..n]).await{break},
                        _=>stderr_open=false,
                    },
                }
            }
        };
        tokio::select! {()=cancel.cancelled()=>{},()=pump=>{}}
    }
    let _ = proc.kill();
    // A failed kill must not pin this task (and its session permit) forever.
    let _ = tokio::time::timeout(REAP_TIMEOUT, proc.wait()).await;
    proc.close();
}

fn resize(raw: &str) -> Option<(u16, u16)> {
    #[derive(serde::Deserialize)]
    struct Size {
        r#type: String,
        cols: u16,
        rows: u16,
    }
    let s: Size = serde_json::from_str(raw).ok()?;
    (s.r#type == "resize" && (2..=2048).contains(&s.cols) && (1..=1024).contains(&s.rows))
        .then_some((s.cols, s.rows))
}

async fn send(ws: &mut WebSocket, bytes: &[u8]) -> bool {
    ws.send(Message::Binary(bytes.to_vec().into()))
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_resize_accepts_only_bounded_controls() {
        assert_eq!(
            resize(r#"{"type":"resize","cols":100,"rows":33}"#),
            Some((100, 33))
        );
        assert_eq!(resize(r#"{"type":"resize","cols":100,"rows":0}"#), None);
        assert_eq!(resize("echo unexpected"), None);
    }

    #[test]
    fn session_limit_caps_concurrent_terminals_and_frees_on_drop() {
        let limit = SessionLimit::new(2);
        let a = limit.try_acquire();
        let b = limit.try_acquire();
        assert!(a.is_some() && b.is_some());
        assert!(limit.try_acquire().is_none());
        drop(a);
        assert!(limit.try_acquire().is_some());
    }
}

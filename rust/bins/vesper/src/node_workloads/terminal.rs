//! A terminal connection owns its guest process until disconnect or Stop.
use axum::{Router,extract::ws::{WebSocketUpgrade,WebSocket,Message},http::{HeaderMap,StatusCode},response::IntoResponse,routing::get};
use tokio::io::{AsyncReadExt,AsyncWriteExt};
use vesper_runner::engine::backend::ExecSpec;
use super::*;

pub(super) fn router(handler:MicroVmWorkloadHandler,workspace:Uuid,run:String,token:String,cancel:CancellationToken)->Router{
    Router::new().route("/",get(move |headers:HeaderMap,ws:WebSocketUpgrade|async move{
        if headers.get("x-vesper-workload").and_then(|h|h.to_str().ok())!=Some(token.as_str()) || cancel.is_cancelled(){
            return StatusCode::FORBIDDEN.into_response();
        }
        ws.on_upgrade(move|socket|session(handler,workspace,run,cancel,socket))
    }))
}

async fn session(handler:MicroVmWorkloadHandler,workspace:Uuid,run:String,cancel:CancellationToken,mut ws:WebSocket){
    let (env,networks)=handler.environment(&workspace.to_string(),&run).await;
    let spec=ExecSpec{name:"dev-session".into(),argv:vec!["sh".into(),"-c".into(),"if command -v script >/dev/null; then exec script -qec 'exec sh -i' /dev/null; else exec sh -i; fi".into()],env,networks,..Default::default()};
    let Ok(proc)=handler.mv.start_process(&cancel,&run,spec).await else{
        let _=ws.send(Message::Close(None)).await;
        return;
    };
    if let (Some(mut input),Some(mut output),Some(mut errors))=(proc.take_stdin(),proc.take_stdout(),proc.take_stderr()){
        let mut buf=[0;8192];
        let mut err=[0;4096];
        let pump=async{
            loop{
                tokio::select!{
                    msg=ws.recv()=>match msg{
                        Some(Ok(Message::Binary(b)))=>if input.write_all(&b).await.is_err(){break},
                        Some(Ok(Message::Text(t)))=>if input.write_all(t.as_bytes()).await.is_err(){break},
                        Some(Ok(Message::Ping(_) | Message::Pong(_)))=>{},
                        _=>break,
                    },
                    n=output.read(&mut buf)=>if !send(&mut ws,&buf,n).await{break},
                    n=errors.read(&mut err)=>if !send(&mut ws,&err,n).await{break},
                }
            }
        };
        tokio::select!{()=cancel.cancelled()=>{},()=pump=>{}}
    }
    let _=proc.kill();
    let _=proc.wait().await;
    proc.close();
}

async fn send(ws:&mut WebSocket,buf:&[u8],n:std::io::Result<usize>)->bool{
    match n{
        Ok(n) if n>0=>ws.send(Message::Binary(buf[..n].to_vec().into())).await.is_ok(),
        _=>false,
    }
}

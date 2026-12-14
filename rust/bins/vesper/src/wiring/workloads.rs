//! Control-plane queue consumer for HTTP and MCP playground requests.
use std::{sync::Arc,time::Duration};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use vesper_http::AppState;
use vesper_proto::runner_node::{WorkloadAction,WorkloadKind,WorkloadState};
use vesper_realtime::{node_lease::NodeLeaseCoordinator,node_workloads::NodeWorkloadTracker};
use vesper_runner::{engine::{playgrounds::{DEFAULT_PLAYGROUND_IDLE_TTL,validate_playground_spec},sandbox_shared::PlaygroundSpec},store::models::Playground};

struct Control {
    pool:PgPool,
    leases:Arc<NodeLeaseCoordinator>,
    tracker:Arc<NodeWorkloadTracker>,
    ttl:i32,
}

pub fn start_workloads(state:&AppState,cancel:CancellationToken,ttl:Duration){
    let ttl=if ttl.is_zero(){DEFAULT_PLAYGROUND_IDLE_TTL}else{ttl};
    let control=Arc::new(Control{ pool:state.pool.clone(),leases:state.node_leases.clone(),tracker:state.node_workloads.clone(),ttl:ttl.as_secs().clamp(1,i32::MAX as u64) as i32});
    tokio::spawn(async move{
        let mut jobs=tokio::task::JoinSet::new();
        let mut tick=tokio::time::interval(Duration::from_secs(2));
        loop{
            tokio::select!{
                ()=cancel.cancelled()=>break,
                Some(result)=jobs.join_next()=>match result{
                    Ok(Ok(()))=>{},
                    Ok(Err(e))=>tracing::warn!(%e,"playground dispatch"),
                    Err(e)=>tracing::warn!(%e,"playground task"),
                },
                _=tick.tick(),if jobs.len()<16=>{
                    match control.claim().await {
                        Ok(Some(pg))=>{
                            let c=control.clone();
                            jobs.spawn(async move{c.dispatch(pg).await});
                        }
                        Ok(None)=>{},
                        Err(e)=>tracing::warn!(%e,"claim playground"),
                    }
                }
            }
        }
    });
}

impl Control {
    async fn claim(&self)->sqlx::Result<Option<Playground>>{
        // The timestamp is also the completion fence. A concurrent Stop or
        // spec change wins over the reply to the older launch.
        sqlx::query_as("UPDATE playgrounds SET step='Dispatching', updated_at=now()
            WHERE id=(SELECT id FROM playgrounds WHERE
              (step <> 'Dispatching' OR updated_at < now()-interval '11 minutes')
              AND (state='starting' OR action IS NOT NULL OR
                (state='running' AND last_used_at + idle_ttl_s * interval '1 second' < now()))
              ORDER BY updated_at,id LIMIT 1 FOR UPDATE SKIP LOCKED)
            RETURNING *").fetch_optional(&self.pool).await
    }

    async fn dispatch(&self,pg:Playground)->anyhow::Result<()>{
        let action=match pg.action.as_deref(){
            Some("stop")=>WorkloadAction::Stop,
            Some("reset"|"restart")=>WorkloadAction::Restart,
            _ if pg.state=="running"=>WorkloadAction::Stop,
            _=>WorkloadAction::Start,
        };
        let result=self.prepare(&pg,action).await;
        let (state,node,port,error,branch)=match result{
            Ok((node,Some(port),branch))=>("running",Some(node),Some(i32::from(port)),None,branch),
            Ok((_,None,_))=>("stopped",None,None,None,String::new()),
            Err(e)=>("failed",None,None,Some(e.to_string()),String::new()),
        };
        let updated=sqlx::query("UPDATE playgrounds SET state=$3,runner_id=$4,stack=$4,port=$5,error=$6,
            step='',action=NULL,idle_ttl_s=$7,updated_at=now(),error_log='',
            stop_reason=CASE WHEN $3='stopped' THEN CASE WHEN action='stop' THEN 'Stopped' ELSE 'Idle' END ELSE '' END,
            started_at=CASE WHEN $3='running' AND action IS DISTINCT FROM 'reset' THEN now() ELSE started_at END,
            branch=CASE WHEN $9<>'' THEN $9 ELSE branch END,
            data_reset_at=CASE WHEN $3='running' THEN now() ELSE data_reset_at END,
            last_used_at=CASE WHEN $3='running' THEN now() ELSE last_used_at END
            WHERE id=$1 AND updated_at=$2 AND step='Dispatching' AND workspace_id=$8")
            .bind(pg.id).bind(pg.updated_at).bind(state).bind(&node).bind(port).bind(error)
            .bind(self.ttl).bind(pg.workspace_id).bind(branch).execute(&self.pool).await;
        if let Some(owner)=node && !updated.as_ref().is_ok_and(|r|r.rows_affected()>0) && let Some(run)=pg.run_id {
            self.tracker.manage_scoped(&self.leases,&owner,pg.workspace_id,pg.chat_id,run,WorkloadKind::Playground,WorkloadAction::Stop,serde_json::Value::Null).await?;
        }
        updated?;
        Ok(())
    }

    async fn prepare(&self,pg:&Playground,action:WorkloadAction)->anyhow::Result<(String,Option<u16>,String)>{
        let run=pg.run_id.ok_or_else(||anyhow::anyhow!("playground has no run"))?;
        let node=if let Some(owner)=&pg.runner_id {owner.clone()}else{
            sqlx::query_scalar::<_,String>("SELECT assigned_node_id FROM runs WHERE id=$1 AND workspace_id=$2 AND assigned_node_id IS NOT NULL")
                .bind(run).bind(pg.workspace_id).fetch_optional(&self.pool).await?.ok_or_else(||anyhow::anyhow!("no node holds this run"))?
        };
        let payload=if action==WorkloadAction::Stop{serde_json::Value::Null}else{
            let mut spec:PlaygroundSpec=serde_json::from_value(pg.spec.clone())?;
            validate_playground_spec(&mut spec).map_err(anyhow::Error::msg)?;
            serde_json::json!({"id":pg.id,"spec":spec})
        };
        let status=self.tracker.manage_scoped(&self.leases,&node,pg.workspace_id,pg.chat_id,run,WorkloadKind::Playground,action,payload).await?;
        match (action,status.state,status.primary_port()){
            (WorkloadAction::Stop,WorkloadState::Stopped,_)=>Ok((node,None,String::new())),
            (WorkloadAction::Start|WorkloadAction::Restart,WorkloadState::Running,Some(port))=>Ok((node,Some(port),status.message.unwrap_or_default())),
            _=>anyhow::bail!("{}",status.message.unwrap_or_else(||"playground did not reach requested state".into())),
        }
    }
}

//! Person-facing terminal commands use the TUI profile, never server database
//! credentials. Only a user-supplied path or alias can launch a local process.
use crate::commands::Shutdown;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{path::PathBuf, process::Command};
use vesper_transport::{Method, TransportConfig, VesperHttpClient};

#[derive(clap::Subcommand, Debug, PartialEq, Eq)]
pub enum Action {
    /// List recent run checkouts with their host paths.
    Workspaces,
    /// List live runs, including chats.
    Runs,
    /// Print a run's event stream as JSON lines.
    Logs {
        run: uuid::Uuid,
        #[arg(long)]
        follow: bool,
    },
    /// Start a new login shell in a directory. Exit to return.
    Cd { directory: PathBuf },
    /// Open the existing Vesper terminal chat client.
    Chat,
    /// Connect through the system SSH client with agent forwarding off.
    Ssh { target: String },
    /// Inspect Desktop VMs available through this profile.
    Vm {
        #[command(subcommand)]
        action: Vm,
    },
}
#[derive(clap::Subcommand, Debug, PartialEq, Eq)]
pub enum Vm {
    List,
}

fn launch(cmd: &mut Command) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(cmd.exec().into())
    }
    #[cfg(not(unix))]
    {
        ensure!(cmd.status()?.success(), "command failed");
        Ok(())
    }
}

fn service() -> Result<VesperHttpClient> {
    let path = std::env::var_os("VESPER_TUI_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(TransportConfig::default_path);
    let cfg = TransportConfig::load_from(&path)?;
    let name = std::env::var("VESPER_TUI_PROFILE").ok();
    let (_, profile) = cfg
        .resolve_profile(name.as_deref())
        .context("No CLI profile. Run vesper-tui login first.")?;
    Ok(VesperHttpClient::from_profile(profile)?)
}

async fn get(http: &VesperHttpClient, path: &str) -> Result<Value> {
    Ok(tokio::time::timeout(
        std::time::Duration::from_secs(20),
        http.request_json(Method::GET, path, None::<&Value>, &[]),
    )
    .await??)
}

fn event_lines(data: &Value, cursor: &mut i64) -> Result<Vec<String>> {
    let mut lines = vec![];
    for row in data["events"].as_array().context("Missing events")? {
        let seq = row["seq"].as_i64().context("Missing event sequence")?;
        if seq > *cursor {
            lines.push(row.to_string());
            *cursor = seq;
        }
    }
    Ok(lines)
}

pub async fn run(action: Action, shutdown: Shutdown) -> Result<()> {
    match action {
        Action::Chat => {
            launch(&mut Command::new("vesper-tui")).context("Install vesper-tui to use vesper chat")
        }
        Action::Cd { directory } => {
            let path = directory.canonicalize().context("Directory not found")?;
            ensure!(path.is_dir(), "Choose a directory");
            launch(
                Command::new(std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into()))
                    .arg("-l")
                    .current_dir(path),
            )
        }
        Action::Ssh { target } => {
            ensure!(
                !target.is_empty()
                    && !target.starts_with('-')
                    && target
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_.-@:%".contains(&c)),
                "Enter a host or SSH config alias"
            );
            launch(Command::new("/usr/bin/ssh").args(["-a", "--", &target]))
        }
        Action::Vm { action: Vm::List } => {
            let http = service()?;
            let catalog = get(&http, "/api/v1/terminal/targets").await?;
            for node in catalog["desktop_nodes"]
                .as_array()
                .context("No desktop inventory")?
                .iter()
                .filter_map(Value::as_str)
            {
                let path = if node.is_empty() {
                    "/api/v1/desktops?local_only=true".to_owned()
                } else {
                    let mut url = reqwest::Url::parse("http://localhost/api/v1/desktops")?;
                    url.query_pairs_mut().append_pair("node_id", node);
                    format!("{}?{}", url.path(), url.query().unwrap_or_default())
                };
                let inventory = get(&http, &path).await?;
                println!(
                    "{}",
                    serde_json::json!({"node":node,"desktops":inventory["desktops"]})
                );
            }
            Ok(())
        }
        Action::Runs | Action::Workspaces => {
            let http = service()?;
            let folders = matches!(action, Action::Workspaces);
            let path = if folders {
                "/api/v1/runs?include_chat=true&state=all"
            } else {
                "/api/v1/runs?include_chat=true"
            };
            for row in get(&http, path).await?["runs"]
                .as_array()
                .context("Missing run inventory")?
            {
                if !folders || row["workspace_path"].is_string() {
                    println!(
                        "{}",
                        serde_json::json!({"run":row["id"],"state":row["state"],"title":row["work_title"],"branch":row["checkpoint_branch"],"directory":row["workspace_path"]})
                    );
                }
            }
            Ok(())
        }
        Action::Logs { run, follow } => {
            let http = service()?;
            let mut cursor = 0;
            loop {
                let path = format!("/api/v1/runs/{run}/events?after={cursor}");
                let data = tokio::select! {()=shutdown.clone().wait()=>return Ok(()),data=get(&http,&path)=>data?};
                let lines = event_lines(&data, &mut cursor)?;
                if lines.is_empty() {
                    if !follow {
                        return Ok(());
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
                for line in lines {
                    println!("{line}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_cli_follows_only_new_events_and_escapes_output() {
        let data = serde_json::json!({"events":[{"seq":1},{"seq":2,"payload":"\u{1b}[31m"}]});
        let mut cursor = 1;
        let lines = event_lines(&data, &mut cursor).unwrap();
        assert_eq!(lines.len(), 1);
        assert!(!lines[0].contains('\u{1b}'));
        assert!(event_lines(&data, &mut cursor).unwrap().is_empty());
    }
}

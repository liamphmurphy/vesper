//! Launch the authenticated server next to the frontend. Only the ephemeral
//! loopback endpoint printed by our child can receive its single-use code.
use super::Event;
use async_channel::Sender;
use std::{path::Path, time::Duration};
use vesper_desktop::{
    platform::HostCapabilities,
    secrets::{SECRETS_KEY_ACCOUNT, SecretStore, SecretToolStore},
    supervisor::{StackConfig, StackSupervisor, SupervisorPhase},
};
use vesper_transport::{AuthConfig, Profile};

type Result<T> = std::result::Result<T, &'static str>;
const UNLOCK: &str = "Unlock Secret Service to start the local workspace.";
const FAILED: &str = "Local server stopped. Check the installation and PostgreSQL log, then retry.";
const SIGN_IN: &str = "Local session setup failed. Restart the local workspace.";

fn configure(data: &Path) -> Result<StackConfig> {
    let bin = std::env::current_exe()
        .map_err(|_| FAILED)?
        .with_file_name("vesper");
    if !bin.is_file() {
        return Err("Install the Vesper server beside vesper-gpui for local work.");
    }
    // Never attach an existing database from a development shell.
    if std::env::var_os("DATABASE_URL").is_some()
        || std::env::var_os("VESPER_COMPANION_ADDR").is_some()
    {
        return Err(
            "Unset DATABASE_URL and VESPER_COMPANION_ADDR before starting the desktop server.",
        );
    }
    let scratch = std::env::var_os("VESPER_USER_DATA_DIR").is_some();
    let backend = if scratch && std::env::var("RUNNER_BACKEND").as_deref() == Ok("fake") {
        "fake"
    } else {
        let host = HostCapabilities::detect();
        if !host.has_kvm
            || (host.vm_driver.is_none() && std::env::var_os("VESPER_KVM_BIN").is_none())
            || std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/kvm")
                .is_err()
        {
            return Err(
                "Local work needs /dev/kvm access and a KVM driver. Install Cloud Hypervisor or connect to a server.",
            );
        }
        "microvm"
    };
    let key = if scratch {
        std::env::var("VESPER_SCRATCH_SECRETS_KEY").map_err(|_| UNLOCK)?
    } else {
        let store = SecretToolStore::default();
        if data.join("postgres/PG_VERSION").exists()
            && store
                .get(SECRETS_KEY_ACCOUNT)
                .map_err(|_| UNLOCK)?
                .is_none()
        {
            return Err(
                "Restore the original local server key in Secret Service before reopening this database.",
            );
        }
        store.load_or_generate_secrets_key().map_err(|_| UNLOCK)?
    };
    let mut config = StackConfig::new(bin);
    config.current_dir = Some(data.into());
    config.args.extend([
        "--addr".into(),
        "127.0.0.1:0".into(),
        "--data-dir".into(),
        data.to_str().ok_or(FAILED)?.into(),
    ]);
    config.shutdown_grace = Duration::from_secs(20);
    config.env = vec![
        ("SECRETS_KEY".into(), key),
        ("VESPER_APP_SIGN_IN_CODE".into(), "stdout".into()),
        ("RUNNER_BACKEND".into(), backend.into()),
        ("RUNNER_VM_DRIVER".into(), "kvm".into()),
    ];
    Ok(config)
}

fn endpoint(raw: &str) -> Result<url::Url> {
    let url = url::Url::parse(raw).map_err(|_| SIGN_IN)?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.port().unwrap_or_default() == 0
        || crate::live::origin(raw).is_err()
    {
        return Err(SIGN_IN);
    }
    Ok(url)
}

async fn redeem(raw: &str, code: &str) -> Result<Profile> {
    let mut url = endpoint(raw)?;
    let origin = url.origin().ascii_serialization();
    url.set_path("/api/v1/sign-in");
    url.query_pairs_mut().append_pair("code", code);
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| SIGN_IN)?
        .get(url)
        .send()
        .await
        .map_err(|_| SIGN_IN)?;
    if !(200..400).contains(&response.status().as_u16()) {
        return Err(SIGN_IN);
    }
    let token = response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| {
            v.to_str()
                .ok()?
                .split(';')
                .next()?
                .strip_prefix("vesper_session=")
        })
        .find(|s| !s.is_empty())
        .ok_or(SIGN_IN)?;
    Ok(Profile {
        url: origin,
        auth: AuthConfig::Cookie {
            cookie_name: "vesper_session".into(),
            token: token.into(),
        },
        ..Default::default()
    })
}

pub(super) async fn run(
    data: &Path,
    events: &Sender<Event>,
    stop: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<()> {
    let config = configure(data)?;
    if *stop.borrow() {
        return Ok(());
    }
    let server = StackSupervisor::spawn(config);
    let mut state = server.subscribe();
    let mut started = None;
    let mut deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let result = loop {
        let current = state.borrow_and_update().clone();
        match current.phase {
            SupervisorPhase::Failed | SupervisorPhase::Stopped => break Err(FAILED),
            SupervisorPhase::Restarting if started.take().is_some() => {
                deadline = tokio::time::Instant::now() + Duration::from_secs(180);
                let _ = events.send(Event::Restarting).await;
            }
            SupervisorPhase::Ready if started != Some(current.restarts) => {
                let (Some(url), Some(code)) = (current.ready_url, current.sign_in_code) else {
                    break Err(SIGN_IN);
                };
                match redeem(&url, &code).await {
                    Ok(profile) => {
                        started = Some(current.restarts);
                        if events.send(Event::Ready(Box::new(profile))).await.is_err() {
                            break Ok(());
                        }
                    }
                    Err(e) => break Err(e),
                }
            }
            _ => {}
        }
        tokio::select! {
            _=stop.changed()=>break Ok(()),
            change=state.changed()=>if change.is_err(){break Err(FAILED);},
            _=tokio::time::sleep_until(deadline),if started.is_none()=>break Err("Local server startup timed out. Check the PostgreSQL log."),
        }
    };
    let _ = server.shutdown().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_child_loopback_origin_can_receive_a_code() {
        assert!(endpoint("http://127.0.0.1:41723").is_ok());
        for bad in [
            "http://127.0.0.1:0",
            "http://localhost:8123",
            "http://127.0.0.1:99/a",
            "http://127.0.0.1:1234@other.test",
            "https://example.org",
        ] {
            assert!(endpoint(bad).is_err());
        }
    }
}

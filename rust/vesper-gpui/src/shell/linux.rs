//! The Wayland application owns one session bus connection helper and one optional stack.
//! Keep the lock until the server and its embedded database have shut down.
use super::*;
use async_channel::{Receiver, Sender};
use std::{path::PathBuf, time::Duration};
use tokio::{runtime::Runtime, sync::watch};
use vesper_desktop::{
    paths::DesktopDirs,
    supervisor::{DeepLinkIpc, SingleInstanceGuard},
};
mod services;
mod stack;

pub const ID: &str = "dev.vesper.Desktop";
const ACTIVATE: &str = "vesper://activate";
pub enum Event {
    Open(String),
    Ready(Box<vesper_transport::Profile>),
    Restarting,
    Failed(&'static str),
    Screenshot(PathBuf),
    Warning(&'static str),
}
pub struct Session {
    rt: Runtime,
    _instance: SingleInstanceGuard,
    _ipc: DeepLinkIpc,
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}
pub struct Launch {
    events: Receiver<Event>,
    local: bool,
    start: Sender<()>,
    actions: Sender<Event>,
}
pub(super) struct Services {
    start: Sender<()>,
    actions: Sender<Event>,
}
impl Global for Services {}

fn target(raw: &str) -> Option<String> {
    if raw == ACTIVATE {
        return Some(String::new());
    }
    host::deep_link(raw.into())?["open"]
        .as_str()
        .map(str::to_owned)
}

pub fn init() -> Result<Option<(Session, Launch)>, &'static str> {
    let dirs = DesktopDirs::resolve().map_err(|_| "Missing XDG directories")?;
    if !dirs.data_dir.is_absolute()
        || !std::env::var_os("XDG_RUNTIME_DIR")
            .is_some_and(|v| std::path::Path::new(&v).is_absolute())
    {
        return Err("A private XDG_RUNTIME_DIR and absolute data directory are required.");
    }
    dirs.ensure_dirs()
        .map_err(|_| "Cannot prepare the Vesper desktop directories.")?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|_| "Cannot start desktop services.")?;
    let raw = std::env::args()
        .skip(1)
        .find(|s| s.starts_with("vesper:"))
        .unwrap_or_else(|| ACTIVATE.into());
    let path = target(&raw).ok_or("Invalid Vesper link.")?;
    let socket = dirs.deep_link_socket_path();
    let Some(lock) = SingleInstanceGuard::try_acquire(&dirs.instance_lock_path())
        .map_err(|_| "Cannot lock Vesper.")?
    else {
        rt.block_on(async {
            for _ in 0..20 {
                if tokio::time::timeout(
                    Duration::from_secs(1),
                    DeepLinkIpc::send_deep_link(&socket, &raw),
                )
                .await
                .is_ok_and(|r| r.is_ok())
                {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err("Vesper is running but could not be activated.")
        })?;
        return Ok(None);
    };
    let (ipc, mut links) = {
        let _guard = rt.enter();
        DeepLinkIpc::bind(&socket).map_err(|_| "Could not register the Vesper link handler.")?
    };
    let (tx, events) = async_channel::bounded(64);
    if !path.is_empty() {
        let _ = tx.try_send(Event::Open(path));
    }
    let actions = tx.clone();
    rt.spawn(async move {
        while let Some(url) = links.recv().await {
            if let Some(path) = target(&url) {
                let _ = actions.send(Event::Open(path)).await;
            }
        }
    });
    let (start, requests) = async_channel::bounded::<()>(1);
    let (stop, mut halt) = watch::channel(false);
    let data = dirs.data_dir;
    let actions = tx.clone();
    let task = rt.spawn(async move {
        loop {
            tokio::select! {
                _=halt.changed()=>return,
                r=requests.recv()=>if r.is_err(){return;}
            }
            match stack::run(&data, &actions, &mut halt).await {
                Err(e) => {
                    let _ = actions.send(Event::Failed(e)).await;
                }
                Ok(()) => return,
            }
        }
    });
    let local = std::env::args().any(|s| s == "--local");
    let session = Session {
        rt,
        _instance: lock,
        _ipc: ipc,
        stop,
        task,
    };
    Ok(Some((
        session,
        Launch {
            events,
            start,
            local,
            actions: tx,
        },
    )))
}
impl Session {
    pub fn shutdown(self) {
        let _ = self.stop.send(true);
        let _ = self.rt.block_on(self.task);
    }
}
impl Launch {
    pub fn local(&self) -> bool {
        self.local
    }
}
impl Workspace {
    pub fn attach_linux(&mut self, launch: Launch, w: &mut Window, cx: &mut Context<Self>) {
        let Launch {
            events,
            start,
            local,
            actions,
        } = launch;
        services::listen(actions.clone());
        cx.set_global(Services { start, actions });
        if local {
            self.start_local(cx);
        } else if self.desktop.login.is_none() {
            self.account.showing = true;
        }
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this
                    .update_in(cx, |s, w, cx| {
                        match event {
                            Event::Open(path) => {
                                cx.activate(true);
                                w.activate_window();
                                if !path.is_empty() {
                                    s.desktop.links.push(path);
                                    s.open_pending_links(w, cx);
                                }
                            }
                            Event::Screenshot(file) => {
                                s.open_chat(w, cx);
                                s.pages[s.nav.current()].add_files(vec![file]);
                                w.activate_window();
                            }
                            Event::Warning(msg) => s.desktop.warning = Some(msg),
                            Event::Ready(profile) => {
                                s.desktop.embedded = true;
                                s.desktop.host_status = None;
                                s.account.showing = false;
                                s.begin(*profile, false, w, cx);
                            }
                            Event::Restarting => {
                                s.desktop.host_status = Some("Restarting local server…".into());
                                s.account.loading = true;
                            }
                            Event::Failed(e) => {
                                s.desktop.host_status = None;
                                s.account.loading = false;
                                s.account.showing = true;
                                s.account.error = Some(e);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
    pub(super) fn start_local(&mut self, cx: &mut Context<Self>) {
        if self.account.loading || !cx.has_global::<Services>() {
            return;
        }
        if cx.global::<Services>().start.try_send(()).is_ok() {
            self.account.error = None;
            self.account.showing = false;
            self.account.loading = true;
            self.desktop.host_status = Some("Starting local Vesper…".into());
            cx.notify();
        }
    }
    pub(super) fn linux_close_check(&self, w: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        w.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |s, cx| {
                s.recording_safe_to_close(cx) && s.flush_desktop(cx)
            })
            .unwrap_or(true)
        });
    }
}
pub(super) fn notify(chat: &str, description: &'static str, cx: &App) {
    if let Some(bus) = cx.try_global::<Services>()
        && let Some(path) = target(&format!("vesper://chat/{chat}"))
    {
        services::notify(bus.actions.clone(), description, path);
    }
}
pub(super) fn screenshot(cx: &App) {
    if let Some(bus) = cx.try_global::<Services>() {
        services::screenshot(bus.actions.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links_use_the_shared_allowlist() {
        assert_eq!(target("vesper://mission").as_deref(), Some("/mission"));
        assert_eq!(target(ACTIVATE).as_deref(), Some(""));
        for uri in [
            "vesper://chat/../../private",
            "file:///etc/issue",
            "vesper://capture?cmd=run",
            "vesper://activate/launch",
        ] {
            assert!(target(uri).is_none());
        }
    }
}

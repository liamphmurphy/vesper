#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("Vesper GPUI supports macOS and Linux only");

mod desktop;
mod live;
mod model;
mod navigation;
mod shell;

use gpui::{prelude::*, *};
use gpui_component::Root;
use shell::Workspace;

fn main() {
    #[cfg(not(feature = "snapshots"))]
    if std::env::args().any(|a| {
        matches!(
            a.as_str(),
            "--smoke"
                | "--decline"
                | "--multi"
                | "--resume"
                | "--pages"
                | "--destinations"
                | "--engineering"
                | "--workflows"
                | "--interrupt"
                | "--settle"
                | "--spaces"
                | "--auth-check"
                | "--web-check"
                | "--linked-data"
                | "--saved-preview"
                | "--reopen-preview"
                | "--scroll-bench"
                | "--knowledge"
                | "--relaunch"
        )
    }) {
        eprintln!("Rebuild with --features snapshots to run UI checks.");
        std::process::exit(2);
    }
    let demo = std::env::args()
        .nth(1)
        .filter(|arg| arg == "--demo")
        .map(|_| {
            let port = std::env::args()
                .nth(2)
                .and_then(|p| p.parse::<u16>().ok())
                .expect("missing demo port");
            let token = std::io::read_to_string(std::io::stdin()).expect("missing demo session");
            assert!(!token.trim().is_empty(), "missing demo session");
            (port, token)
        });
    let app = gpui_platform::application().with_assets(gpui_kit_assets::AllAssets);
    #[cfg(target_os = "linux")]
    let app = if std::env::var_os("GPUI_HEADLESS").is_none() {
        let mut env = GraphicalEnvironment::detect();
        if env.wayland_display.as_ref().is_none_or(|s| s.is_empty()) {
            eprintln!("Vesper requires a Wayland session.");
            std::process::exit(1);
        }
        env.x11_display = None;
        app.with_windowing(WindowingRequest::Windowed(env))
    } else {
        app
    };
    // Fixtures must never connect to a remembered server or touch a real keychain.
    let persistent = demo.is_none()
        && (!cfg!(feature = "snapshots")
            || (shell::host::managed()
                && std::env::var_os("VESPER_USER_DATA_DIR").is_some_and(|s| !s.is_empty())
                && std::env::var_os("VESPER_SCRATCH_SECRETS_KEY").is_some()));
    #[cfg(target_os = "linux")]
    let (session, launch) = if persistent {
        match shell::linux::init() {
            Ok(Some((session, launch))) => (Some(session), Some(launch)),
            Ok(None) => return,
            Err(e) => {
                eprintln!("Vesper: {e}");
                std::process::exit(1)
            }
        }
    } else {
        (None, None)
    };
    let startup = persistent.then(desktop::Store::load);
    #[cfg(target_os = "linux")]
    let startup = if launch.as_ref().is_some_and(|l| l.local()) {
        startup.map(|r| r.map(|(store, _)| (store, None)))
    } else {
        startup
    };
    let managed = persistent && shell::host::managed();
    let (tx, rx) = async_channel::unbounded();
    if managed {
        let reopen = tx.clone();
        app.on_reopen(move |_| {
            let _ = reopen.try_send(serde_json::json!({"action":"activate"}));
        });
        let links = tx.clone();
        app.on_open_urls(move |urls| {
            for event in shell::host::open_urls(urls) {
                let _ = links.try_send(event);
            }
        });
    }
    app.run(move |cx| {
        if managed {
            shell::host::start(tx, rx, cx);
        }
        #[cfg(target_os = "linux")]
        cx.set_app_identity(shell::linux::ID, "Vesper");
        gpui_component::init(cx);
        shell::install_prompts(cx);
        shell::install_menu(cx);
        shell::init_theme(cx);
        let width = 1160.;
        #[cfg(feature = "snapshots")]
        let width = if std::env::var_os("VESPER_GPUI_NARROW").is_some() {
            760.
        } else {
            width
        };
        let height = 760.;
        #[cfg(feature = "snapshots")]
        let reference = std::env::var("VESPER_GPUI_REFERENCE")
            .ok()
            .filter(|_| demo.is_none() && std::env::var_os("VESPER_GPUI_SNAPSHOT").is_some());
        #[cfg(feature = "snapshots")]
        let (width, height) = match reference.as_deref() {
            Some("1440") => (1440., 900.),
            Some("study") => (1280., 825.),
            Some("1280") => (1280., 720.),
            Some("tall") => (1280., 1080.),
            Some("860") => (860., 720.),
            Some("760") => (760., 720.),
            None if matches!(
                std::env::args().nth(3).as_deref(),
                Some("--knowledge" | "--relaunch")
            ) =>
            {
                (if width == 760. { width } else { 1280. }, 720.)
            }
            None => (width, height),
            _ => panic!("Use study, tall, 1440, 1280, 860 or 760 for VESPER_GPUI_REFERENCE"),
        };
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let frame = if persistent {
            desktop::Frame::restore(cx)
        } else {
            None
        };
        cx.open_window(
            WindowOptions {
                window_bounds: Some(frame.unwrap_or(WindowBounds::Windowed(bounds))),
                #[cfg(target_os = "linux")]
                app_id: Some(shell::linux::ID.to_owned()),
                window_min_size: Some(size(px(700.), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(shell::host::name().into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(19.))),
                }),
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx| {
                    let mut workspace = Workspace::new(window, cx);
                    #[cfg(feature = "snapshots")]
                    if std::env::args().nth(1).as_deref() == Some("--auth-check") {
                        workspace.auth_check(
                            std::env::args().nth(2).unwrap().parse().unwrap(),
                            window,
                            cx,
                        );
                    }
                    #[cfg(feature = "snapshots")]
                    if reference.is_some() {
                        workspace.reference(width == 760., window, cx);
                    }
                    #[cfg(feature = "snapshots")]
                    if let Some((port, token)) = demo.as_ref()
                        && matches!(
                            std::env::args().nth(3).as_deref(),
                            Some("--knowledge" | "--relaunch")
                        )
                    {
                        workspace.knowledge_check(*port, token.clone(), window, cx);
                        return workspace;
                    }
                    if let Some((port, token)) = demo {
                        workspace.connect(port, token, window, cx);
                    }
                    workspace
                });
                #[cfg(feature = "snapshots")]
                if std::env::args().nth(1).as_deref() == Some("--scroll-bench") {
                    view.update(cx, |view, cx| view.scroll_bench(window, cx));
                }
                if let Some(startup) = startup {
                    view.update(cx, |view, cx| {
                        view.resume_desktop(startup, window, cx);
                        #[cfg(target_os = "linux")]
                        if let Some(launch) = launch {
                            view.attach_linux(launch, window, cx);
                        }
                        if managed {
                            view.attach_host(window, cx);
                        }
                    });
                }
                #[cfg(feature = "snapshots")]
                #[cfg(target_os = "macos")]
                if std::env::args().nth(1).as_deref() == Some("--web-check") {
                    view.update(cx, |view, cx| view.web_check(window, cx));
                }
                #[cfg(feature = "snapshots")]
                if let Some(path) = std::env::var_os("VESPER_GPUI_SNAPSHOT") {
                    capture(
                        window,
                        path,
                        if std::env::var_os("VESPER_GPUI_MOCK").is_some()
                            || std::env::var_os("VESPER_GPUI_CARD").is_some()
                        {
                            40
                        } else {
                            8
                        },
                    );
                }
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
    #[cfg(target_os = "linux")]
    if let Some(session) = session {
        session.shutdown();
    }
}

// Render our own Metal scene only, without screen recording permission.
#[cfg(feature = "snapshots")]
fn capture(window: &mut Window, path: std::ffi::OsString, frames: usize) {
    window.on_next_frame(move |window, cx| {
        if frames > 0 {
            capture(window, path, frames - 1);
            window.refresh();
        } else {
            window
                .render_to_image()
                .expect("render GPUI scene")
                .save(path)
                .expect("save PNG");
            cx.quit();
        }
    });
}

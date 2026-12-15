#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("Vesper GPUI supports macOS and Linux only");

mod desktop;
mod live;
mod model;
mod navigation;
mod shell;

use gpui::{prelude::*, *};
use gpui_component::{Root, Theme, ThemeMode};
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
                | "--spaces"
                | "--auth-check"
                | "--web-check"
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
    // Fixtures must never connect to a remembered server or touch a real keychain.
    let persistent = demo.is_none()
        && (!cfg!(feature = "snapshots")
            || (shell::host::managed()
                && std::env::var_os("VESPER_USER_DATA_DIR").is_some_and(|s| !s.is_empty())
                && std::env::var_os("VESPER_SCRATCH_SECRETS_KEY").is_some()));
    let startup = persistent.then(desktop::Store::load);
    let managed = persistent && shell::host::managed();
    let app = gpui_platform::application().with_assets(gpui_kit_assets::AllAssets);
    let (tx, rx) = async_channel::unbounded();
    if managed {
        let reopen = tx.clone();
        app.on_reopen(move |_| {
            let _ = reopen.try_send(serde_json::json!({"action":"activate"}));
        });
        let links = tx.clone();
        app.on_open_urls(move |urls| {
            for event in urls.into_iter().filter_map(shell::host::deep_link) {
                let _ = links.try_send(event);
            }
        });
    }
    app.run(move |cx| {
        if managed {
            shell::host::start(tx, rx, cx);
        }
        gpui_component::init(cx);
        shell::install_menu(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        Theme::update(cx, |theme| {
            theme.colors.primary = rgb(0x0a84ff).into();
            theme.colors.link = rgb(0x68afff).into();
            theme.colors.link_hover = rgb(0x91c4ff).into();
            theme.colors.table = rgb(0x242426).into();
            theme.colors.table_even = rgb(0x252527).into();
            theme.colors.table_head = rgb(0x303033).into();
            theme.colors.table_head_foreground = rgb(0xf2f2f4).into();
            theme.colors.table_row_border = rgb(0x38383b).into();
            theme.colors.button_primary = theme.colors.primary;
            theme.colors.button_primary_hover = rgb(0x379aff).into();
            theme.colors.button_primary_active = rgb(0x0066cc).into();
            theme.colors.button_primary_foreground = rgb(0xffffff).into();
        });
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
            _ => panic!("Use tall, 1280, 860 or 760 for VESPER_GPUI_REFERENCE"),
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
                        if std::env::var_os("VESPER_GPUI_MOCK").is_some() {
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

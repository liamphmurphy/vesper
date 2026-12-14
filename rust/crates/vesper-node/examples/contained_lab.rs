//! Manual check of a contained process on a real kernel (see
//! `spikes/contained-sandbox/lab`): starts a turn's network session and a
//! stand-in MCP server, launches `contained_lab child` through the real
//! wrap (bubblewrap + `vesper-contained-exec` on Linux, Seatbelt on macOS)
//! and prints one PASS/FAIL line per probe. Needs `VESPER_SANDBOX_EXEC_BIN`.
use std::io::{Read as _, Write as _};
use std::net::{TcpStream, UdpSocket};
use std::path::PathBuf;
use std::time::Duration;

use vesper_node::contained::{self, ContainedLaunch};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("child") => child(&args[2..]),
        _ => parent(),
    }
}

#[allow(clippy::unwrap_used, clippy::expect_used)]
fn parent() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mcp_port = mcp.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = mcp.accept().await else {
                    return;
                };
                use tokio::io::AsyncWriteExt as _;
                let _ = s.write_all(b"MCP-OK").await;
            }
        });
        // Host resources the sandbox must not reach.
        let _ = std::fs::create_dir_all("/run");
        let _ = std::fs::remove_file("/run/test.sock");
        let _unix = std::os::unix::net::UnixListener::bind("/run/test.sock").ok();
        let outside = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let outside_port = outside.local_addr().unwrap().port();

        let session =
            contained::ContainedSession::start(Some(&format!("http://127.0.0.1:{mcp_port}/mcp")))
                .await
                .expect("session");
        let proxy_port = session.net.proxy_port.unwrap();
        let token = session.token().to_owned();
        let work = PathBuf::from(std::env::var("LAB_WORK").unwrap_or("/work".into()));
        std::fs::create_dir_all(&work).unwrap();
        let work = std::fs::canonicalize(work).unwrap();
        let me = std::env::current_exe().unwrap();
        let run_home = PathBuf::from("/runhome");
        std::fs::create_dir_all(&run_home).unwrap();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let mut roots =
            contained::host_read_roots(std::env::var("PATH").ok().as_deref(), home.as_deref());
        roots.push(contained::ReadRoot {
            path: me.parent().unwrap().to_path_buf(),
            alias: None,
        });
        let launch = ContainedLaunch {
            roots,
            ro: Vec::new(),
            rw: vec![work.clone()],
            net: session.net.clone(),
            home,
            home_dir: Some(run_home.clone()),
            chdir: work.clone(),
        };
        let argv = contained::wrap_argv(
            &launch,
            vec![
                me.to_string_lossy().into_owned(),
                "child".into(),
                proxy_port.to_string(),
                token,
                mcp_port.to_string(),
                outside_port.to_string(),
                work.to_string_lossy().into_owned(),
            ],
        )
        .expect("wrap");
        println!("argv: {}", argv.join(" "));
        let mut cmd = tokio::process::Command::new(&argv[0]);
        cmd.args(&argv[1..]).envs(session.env());
        let status = cmd.status().await.unwrap();
        println!("child exit: {status}");
        println!(
            "run home kept the turn's dotfile: {}",
            run_home.join(".x").is_file()
        );
        for d in session.drain_denials() {
            println!("proxy denied: {d}");
        }
        println!(
            "preflight: {:?}",
            contained::preflight()
                .await
                .map_err(|e| e.chars().take(200).collect::<String>())
        );
    });
}

fn line(name: &str, expect_ok: bool, res: Result<String, String>) {
    let verdict = if res.is_ok() == expect_ok {
        "PASS"
    } else {
        "FAIL"
    };
    let expected = if expect_ok { "allow" } else { "deny" };
    println!("[{verdict}] {name:<48} expected={expected} got={res:?}");
}

fn tcp(addr: &str) -> Result<String, String> {
    let addr = addr.parse().map_err(|e| format!("{e}"))?;
    TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map(|_| "connected".into())
        .map_err(|e| e.to_string())
}

fn via_proxy(port: u16, token: &str, host: &str) -> Result<String, String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(15))).ok();
    let auth = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!("nono:{token}"),
    );
    write!(
        s,
        "CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
    )
    .map_err(|e| e.to_string())?;
    let mut buf = [0u8; 256];
    let n = s.read(&mut buf).map_err(|e| e.to_string())?;
    let status = String::from_utf8_lossy(&buf[..n])
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    if status.contains(" 200") {
        Ok(status)
    } else {
        Err(status)
    }
}

fn child(args: &[String]) {
    let (Some(proxy), Some(token), Some(mcp), Some(outside), Some(work)) = (
        args.first(),
        args.get(1),
        args.get(2),
        args.get(3),
        args.get(4),
    ) else {
        eprintln!("usage: child PROXY TOKEN MCP OUTSIDE WORK");
        return;
    };
    let proxy: u16 = proxy.parse().unwrap_or(0);
    let s = |r: std::io::Result<()>| r.map(|()| "ok".to_string()).map_err(|e| e.to_string());
    let ok_file = format!("{work}/ok.txt");
    line(
        "write <work>/ok.txt (granted rw)",
        true,
        s(std::fs::write(&ok_file, "hi")),
    );
    line(
        "write /usr/nope (read-only root)",
        false,
        s(std::fs::write("/usr/nope", "x")),
    );
    line(
        "read ~/secret (home is the run's own)",
        false,
        std::fs::read_to_string("/root/secret")
            .map(|_| "read".into())
            .map_err(|e| e.to_string()),
    );
    line(
        "write ~/.x (run home)",
        true,
        s(std::fs::write("/root/.x", "x")),
    );
    line(
        "read /var (not granted)",
        false,
        std::fs::read_dir("/var")
            .map(|_| "listed".into())
            .map_err(|e| e.to_string()),
    );
    line(
        "write /tmp/x (private tmpfs)",
        true,
        s(std::fs::write("/tmp/x", "x")),
    );
    line("tcp 1.1.1.1:443 direct", false, tcp("1.1.1.1:443"));
    line(
        "tcp 1.1.1.1:<proxy port> direct",
        false,
        tcp(&format!("1.1.1.1:{proxy}")),
    );
    line(
        "tcp 127.0.0.1:<host-only port>",
        false,
        tcp(&format!("127.0.0.1:{outside}")),
    );
    line(
        "udp 1.1.1.1:53",
        false,
        UdpSocket::bind("0.0.0.0:0")
            .and_then(|u| u.send_to(b"x", "1.1.1.1:53"))
            .map(|n| format!("sent {n}"))
            .map_err(|e| e.to_string()),
    );
    line(
        "unix /run/test.sock (docker.sock stand-in)",
        false,
        std::os::unix::net::UnixStream::connect("/run/test.sock")
            .map(|_| "connected".into())
            .map_err(|e| e.to_string()),
    );
    let mut mcp_reply = String::new();
    line(
        "MCP via loopback bridge",
        true,
        TcpStream::connect(("127.0.0.1", mcp.parse::<u16>().unwrap_or(0)))
            .and_then(|mut c| {
                c.set_read_timeout(Some(Duration::from_secs(5)))?;
                c.read_to_string(&mut mcp_reply)
            })
            .map_err(|e| e.to_string())
            .and_then(|_| {
                if mcp_reply == "MCP-OK" {
                    Ok(mcp_reply.clone())
                } else {
                    Err(mcp_reply.clone())
                }
            }),
    );
    line(
        "CONNECT crates.io via proxy",
        true,
        via_proxy(proxy, token, "crates.io"),
    );
    line(
        "CONNECT example.com via proxy",
        false,
        via_proxy(proxy, token, "example.com"),
    );
    line(
        "CONNECT crates.io, wrong token",
        false,
        via_proxy(proxy, "wrong", "crates.io"),
    );
    let pids = std::fs::read_dir("/proc")
        .map(|d| {
            d.flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .bytes()
                        .all(|b| b.is_ascii_digit())
                })
                .count()
        })
        .unwrap_or(0);
    line(
        "/proc shows only the sandbox's processes",
        true,
        if (1..8).contains(&pids) {
            Ok(format!("{pids} pids"))
        } else {
            Err(format!("{pids} pids"))
        },
    );
    line(
        "read /proc/self/status",
        true,
        std::fs::read_to_string("/proc/self/status")
            .map(|_| "read".into())
            .map_err(|e| e.to_string()),
    );
}

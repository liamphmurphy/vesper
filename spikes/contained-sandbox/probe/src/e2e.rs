//! End-to-end: proxy in the (unsandboxed) parent, a helper that applies the
//! sandbox and execs the child, and a child that tries allowed and denied access.
use std::io::{Read, Write};
use std::net::{TcpStream, UdpSocket};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

fn line(name: &str, expect_ok: bool, res: Result<String, String>) {
    let ok = res.is_ok();
    let verdict = if ok == expect_ok { "PASS" } else { "FAIL" };
    println!("[{verdict}] {name:<44} expected={} got={res:?}", if expect_ok { "allow" } else { "deny" });
}

/// Parent: start the proxy, then run `self sandbox-exec <port> <work> -- self child ...`.
pub fn run() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let cfg = nono_proxy::ProxyConfig {
            allowed_hosts: vec!["crates.io".into()],
            strict_connect_auth: true,
            ..Default::default()
        };
        let handle = nono_proxy::start(cfg).await.expect("start proxy");
        let envs = handle.env_vars();
        let proxy = envs.iter().find(|(k, _)| k == "HTTPS_PROXY").unwrap().1.clone();
        let port: u16 = proxy.rsplit(':').next().unwrap().parse().unwrap();
        let token = envs.iter().find(|(k, _)| k == "NONO_PROXY_TOKEN").unwrap().1.clone();
        let me = std::env::current_exe().unwrap();
        // A Unix socket outside every grant, standing in for /run/docker.sock.
        std::fs::create_dir_all("/run").ok();
        let _ = std::fs::remove_file("/run/test.sock");
        let unix = std::os::unix::net::UnixListener::bind("/run/test.sock").ok();
        if let Some(l) = &unix { l.set_nonblocking(true).ok(); }
        let work = std::env::var("PROBE_WORK").unwrap_or("/work".into()); std::fs::create_dir_all(&work).unwrap();
        let status = tokio::task::spawn_blocking(move || {
            let mut cmd = match std::env::var("PROBE_HELPER") {
                // The branch's real helper with a Vesper ContainedPolicy.
                Ok(helper) => {
                    let policy = format!(r#"{{"rw":["{work}"],"ro":["/lib","/usr","/bin","/probe","/etc/ssl"],"proxy_port":{port},"localhost_ports":[]}}"#);
                    println!("helper policy: {policy}");
                    let mut c = Command::new(helper);
                    c.args([policy.as_str(), "--"]);
                    c
                }
                Err(_) => {
                    let mut c = Command::new(&me);
                    c.args(["sandbox-exec", &port.to_string(), &work, "--"]);
                    c
                }
            };
            cmd
                .arg(&me)
                .args(["child", &port.to_string(), &token])
                .status()
                .unwrap()
        })
        .await
        .unwrap();
        println!("child exit: {status}");
        for ev in handle.drain_audit_events() {
            println!("proxy audit: {:?} {:?} {} {:?}", ev.mode, ev.decision, ev.target, ev.reason);
        }
        handle.shutdown();
    });
}

/// Helper (the shape `vesper-node sandbox-exec` would have): apply, then exec.
pub fn sandbox_exec(args: &[String]) {
    let port: u16 = args[0].parse().unwrap();
    let work = &args[1];
    assert_eq!(args[2], "--");
    let me_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let mut caps = nono::CapabilitySet::new()
        .allow_path(&me_dir, nono::AccessMode::Read)
        .unwrap()
        .allow_path(work, nono::AccessMode::ReadWrite)
        .unwrap()
        .proxy_only(port);
    for ro in ["/lib", "/usr", "/bin", "/etc/ssl"] {
        if std::path::Path::new(ro).exists() {
            caps = caps.allow_path(ro, nono::AccessMode::Read).unwrap();
        }
    }
    #[cfg(target_os = "linux")]
    {
        let abi = nono::Sandbox::detect_abi().expect("landlock abi");
        println!("landlock: {abi:?}");
        let fb = nono::Sandbox::apply_seccomp_with_abi(&caps, &abi, nono::sandbox::SeccompOpts::network_baseline())
            .expect("apply sandbox");
        // ProxyOnly needing a seccomp-notify supervisor would mean the kernel lacks
        // Landlock V4 TCP rules: Vesper would refuse rather than run a supervisor.
        assert!(matches!(fb, nono::sandbox::SeccompNetFallback::None), "needs supervisor: {fb:?}");
    }
    #[cfg(target_os = "macos")]
    nono::Sandbox::apply_auto(&caps).expect("apply sandbox");
    let err = Command::new(&args[3]).args(&args[4..]).exec();
    panic!("exec: {err}");
}

fn connect_via_proxy(port: u16, token: &str, host: &str) -> Result<String, String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(10))).ok();
    use base64_lite::encode;
    let auth = encode(&format!("nono:{token}"));
    write!(s, "CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\nProxy-Authorization: Basic {auth}\r\n\r\n").map_err(|e| e.to_string())?;
    let mut buf = [0u8; 256];
    let n = s.read(&mut buf).map_err(|e| e.to_string())?;
    let status = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string();
    if status.contains(" 200") { Ok(status) } else { Err(status) }
}

/// Child: runs inside the sandbox.
pub fn child(args: &[String]) {
    let port: u16 = args[0].parse().unwrap();
    let work = std::env::var("PROBE_WORK").unwrap_or("/work".into());
    let okf = format!("{work}/ok.txt");
    let token = &args[1];
    let s = |r: std::io::Result<()>| r.map(|_| "ok".to_string()).map_err(|e| e.to_string());
    line("read /etc/passwd (not granted)", false, std::fs::read_to_string("/etc/passwd").map(|_| "read".into()).map_err(|e| e.to_string()));
    line("read /root (not granted)", false, std::fs::read_dir("/root").map(|_| "listed".into()).map_err(|e| e.to_string()));
    line("write <work>/ok.txt (granted rw)", true, s(std::fs::write(&okf, "hi")));
    line("write /tmp/nope.txt (not granted)", false, s(std::fs::write("/tmp/nope.txt", "hi")));
    line("write /usr/nope.txt (read-only)", false, s(std::fs::write("/usr/nope.txt", "hi")));
    line("tcp connect 1.1.1.1:443 direct", false, TcpStream::connect_timeout(&"1.1.1.1:443".parse().unwrap(), Duration::from_secs(5)).map(|_| "connected".into()).map_err(|e| e.to_string()));
    line("udp send 1.1.1.1:53 direct", false, UdpSocket::bind("0.0.0.0:0").and_then(|u| u.send_to(b"x", "1.1.1.1:53")).map(|n| format!("sent {n}")).map_err(|e| e.to_string()));
    line("CONNECT crates.io via proxy (allowlisted)", true, connect_via_proxy(port, token, "crates.io"));
    line("CONNECT example.com via proxy (not listed)", false, connect_via_proxy(port, token, "example.com"));
    line("CONNECT crates.io with wrong token", false, connect_via_proxy(port, "wrong", "crates.io"));
    // Landlock TCP rules match the port, not the address.
    line("tcp connect 1.1.1.1:<proxy port> direct", false, TcpStream::connect_timeout(&format!("1.1.1.1:{port}").parse().unwrap(), Duration::from_secs(3)).map(|_| "connected".into()).map_err(|e| e.to_string()));
    line("unix connect /run/test.sock (docker.sock stand-in)", false, std::os::unix::net::UnixStream::connect("/run/test.sock").map(|_| "connected".into()).map_err(|e| e.to_string()));
    line("write /dev/null", true, s(std::fs::write("/dev/null", "x")));
    line("read /proc/self/status", true, std::fs::read_to_string("/proc/self/status").map(|_| "read".into()).map_err(|e| e.to_string()));
    line("read /proc/1/environ (init)", false, std::fs::read("/proc/1/environ").map(|_| "read".into()).map_err(|e| e.to_string()));
    line("spawn /bin/sh -c 'cat /etc/passwd'", false, Command::new("/bin/sh").args(["-c", "cat /etc/passwd >/dev/null"]).status().map_err(|e| e.to_string()).and_then(|st| if st.success() { Ok("read".into()) } else { Err(format!("{st}")) }));
}

mod base64_lite {
    pub fn encode(s: &str) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let b = s.as_bytes();
        let mut out = String::new();
        for c in b.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                if i <= c.len() { out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char) } else { out.push('=') }
            }
        }
        out
    }
}

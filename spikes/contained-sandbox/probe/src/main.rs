//! Spike probe: what nono 0.83 gives a Vesper host-sandboxed tier on this machine.

use std::process::Command;
mod e2e;

fn curl(url: &str, envs: &[(String, String)]) -> String {
    let out = Command::new("curl")
        .args(["-sS", "-o", "/dev/null", "-w", "%{http_code}", "-m", "10", "-A", "generic-client/1.0", url])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .envs(envs.iter().cloned())
        .output()
        .expect("spawn curl");
    format!(
        "status={} http={} err={}",
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr).trim()
    )
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        // 1. What does nono think this kernel supports?
        Some("info") => {
            println!("is_supported = {}", nono::Sandbox::is_supported());
            println!("support_info = {:?}", nono::Sandbox::support_info());
            #[cfg(target_os = "linux")]
            println!("detect_abi   = {:?}", nono::Sandbox::detect_abi().map(|a| format!("{a:?}")));
        }
        // 2. Does applying fail closed when the kernel can't enforce it?
        Some("apply") => {
            let caps = nono::CapabilitySet::new()
                .allow_path("/usr", nono::AccessMode::Read)
                .expect("allow /usr")
                .allow_path(std::env::temp_dir(), nono::AccessMode::ReadWrite)
                .expect("allow tmp")
                .proxy_only(18080);
            let res = nono::Sandbox::apply_auto(&caps);
            println!("apply_auto = {:?}", res.as_ref().map(|r| format!("{r:?}")).map_err(|e| e.to_string()));
            // If it "succeeded", prove whether files are actually restricted.
            if res.is_ok() {
                println!("read /etc/hostname after apply: {:?}", std::fs::read_to_string("/etc/hostname").map_err(|e| e.to_string()));
            }
        }
        // 3. Seccomp-only network block (works without Landlock), then exec a command.
        #[cfg(target_os = "linux")]
        Some("exec-blocknet") => {
            println!("probe_seccomp_block_network_support = {:?}", nono::sandbox::probe_seccomp_block_network_support());        }
        // 4. Domain-filtering proxy as a library.
        Some("proxy") => {
            let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
            rt.block_on(async {
                let cfg = nono_proxy::ProxyConfig {
                    allowed_hosts: vec!["crates.io".into(), "static.crates.io".into()],
                    strict_connect_auth: true,
                    ..Default::default()
                };
                let handle = nono_proxy::start(cfg).await.expect("start proxy");
                let envs = handle.env_vars();
                let shown: Vec<_> = envs.iter().filter(|(k, _)| k == "HTTPS_PROXY").map(|(k, v)| format!("{k}={}", v.split('@').next_back().unwrap_or(""))).collect();
                println!("proxy env: {shown:?}");
                for url in ["https://crates.io/api/v1/crates/nono", "https://example.com/", "http://169.254.169.254/latest/meta-data/"] {
                    let envs = envs.clone();
                    let r = tokio::task::spawn_blocking(move || curl(url, &envs)).await.unwrap();
                    println!("via proxy  {url:<45} {r}");
                }
                // A client that ignores the proxy env goes straight out: only the kernel layer stops it.
                let r = tokio::task::spawn_blocking(|| curl("https://example.com/", &[])).await.unwrap();
                println!("no proxy   {:<45} {r}", "https://example.com/");
                // Wrong token: another local process must not be able to use the proxy.
                let port = envs.iter().find(|(k, _)| k == "HTTPS_PROXY").unwrap().1.rsplit(':').next().unwrap().to_string();
                let bad = vec![("HTTPS_PROXY".to_string(), format!("http://nono:wrong@127.0.0.1:{port}"))];
                let r = tokio::task::spawn_blocking(move || curl("https://crates.io/api/v1/crates/nono", &bad)).await.unwrap();
                println!("bad token  {:<45} {r}", "https://crates.io/");
                for ev in handle.drain_audit_events() {
                    println!("audit: {ev:?}");
                }
                handle.shutdown();
            });
        }
        Some("e2e") => e2e::run(),
        Some("sandbox-exec") => e2e::sandbox_exec(&args[2..]),
        Some("child") => e2e::child(&args[2..]),
        _ => eprintln!("usage: nono_probe info|apply|exec-blocknet CMD..|proxy"),
    }
}

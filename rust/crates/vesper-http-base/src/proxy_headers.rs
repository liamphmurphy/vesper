//! Header filtering for requests and responses Vesper proxies to
//! agent-written workloads (dev workbench, desktops, custom apps): Vesper's
//! own credentials never reach a workload, and a workload can't set them.

/// Cookie names that identify a person to Vesper itself: the browser session and the
/// playground agent token. They must never reach (or be set by) agent-written workloads.
const VESPER_COOKIE_NAMES: [&str; 2] = [vesper_core::auth::SESSION_COOKIE, "vesper_playground"];

/// Prefixes of the bearer tokens Vesper mints (agent `vsp_` / legacy `la_`, node `vrn_`,
/// enrollment `vre_`, companion device `vcd_`, pairing code `vcp_`, browser extension `vbx_`).
/// Sessions are cookie-only, so they are handled by [`VESPER_COOKIE_NAMES`].
const VESPER_BEARER_PREFIXES: [&str; 7] = ["vsp_", "la_", "vrn_", "vre_", "vcd_", "vcp_", "vbx_"];

/// Returns the value of a request header that is safe to forward to a proxied workload, or
/// `None` if the header carries only Vesper credentials.
///
/// * `Cookie`: Vesper's own session / playground cookies are removed; the workload's own
///   cookies still pass.
/// * `Authorization`: a `Bearer` token minted by Vesper (agent, node, enrollment, companion
///   device, pairing or browser-extension token) is dropped. Every other credential (`Basic`,
///   custom schemes, or the workload's own bearer tokens such as JWTs) is the workload's and
///   passes, so apps with their own bearer auth keep working behind the proxy.
pub fn forward_header_value(name: &str, value: &str) -> Option<String> {
    if name.eq_ignore_ascii_case("cookie") {
        let kept: Vec<&str> = value
            .split(';')
            .map(str::trim)
            .filter(|pair| !pair.is_empty())
            .filter(|pair| {
                let cname = pair.split('=').next().unwrap_or("").trim();
                !VESPER_COOKIE_NAMES
                    .iter()
                    .any(|v| v.eq_ignore_ascii_case(cname))
            })
            .collect();
        return (!kept.is_empty()).then(|| kept.join("; "));
    }
    if name.eq_ignore_ascii_case("authorization") {
        let mut parts = value.split_whitespace();
        let scheme = parts.next().unwrap_or("");
        let token = parts.next().unwrap_or("");
        let vesper_token = scheme.eq_ignore_ascii_case("bearer")
            && VESPER_BEARER_PREFIXES.iter().any(|p| token.starts_with(p));
        return (!vesper_token).then(|| value.to_owned());
    }
    Some(value.to_owned())
}

/// Whether a workload response header would set one of Vesper's own cookies on the API origin.
pub fn is_vesper_set_cookie(name: &str, value: &str) -> bool {
    name.eq_ignore_ascii_case("set-cookie") && {
        let cname = value.split('=').next().unwrap_or("").trim();
        VESPER_COOKIE_NAMES
            .iter()
            .any(|v| v.eq_ignore_ascii_case(cname))
    }
}

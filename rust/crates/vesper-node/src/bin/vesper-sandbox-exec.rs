//! `vesper-sandbox-exec <policy-json> -- COMMAND [ARG...]`: applies a
//! contained-host policy to itself, then execs COMMAND (see
//! `vesper_node::contained`). Refuses (exit 126) when the kernel can't
//! enforce the policy.
fn main() {
    std::process::exit(vesper_node::contained::sandbox_exec_main(
        std::env::args_os().collect(),
    ));
}

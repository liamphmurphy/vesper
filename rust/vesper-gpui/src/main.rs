#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("Vesper GPUI supports macOS and Linux only");

fn main() {}

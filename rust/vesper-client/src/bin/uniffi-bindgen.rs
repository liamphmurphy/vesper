pub mod swift_api_gen;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("swift-api") {
        if let Err(err) = swift_api_gen::run_cli(args.get(2..).unwrap_or(&[])) {
            eprintln!("swift-api: {err}");
            std::process::exit(1);
        }
        return;
    }
    uniffi::uniffi_bindgen_main();
    if args.get(1).map(String::as_str) == Some("generate")
        && let Some(out_dir) = arg_value(&args, "--out-dir")
        && let Err(err) =
            swift_api_gen::fix_domain_int_defaults_in_dir(std::path::Path::new(out_dir))
    {
        eprintln!("generate: {err}");
        std::process::exit(1);
    }
}

fn arg_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let idx = args.iter().position(|a| a == flag)?;
    args.get(idx + 1).map(String::as_str)
}

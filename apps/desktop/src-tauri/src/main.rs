fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--fixture-worker") {
        let mode = args.get(2).map(String::as_str).unwrap_or("complete");
        if let Err(error) = sitta_runtime::process::fixture_worker(mode) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    sitta_runtime::run();
}

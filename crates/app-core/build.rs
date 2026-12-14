use std::path::PathBuf;
use std::process::Command;

// Darwin observers that need the SDK's C struct layouts.
const SOURCES: [&str; 2] = ["server_socket", "process_record"];

fn main() {
    // Ship only versions whose offline contracts have been captured and reviewed.
    println!("cargo:rerun-if-changed=tests/cli_contracts/sources.json");
    let contracts: serde_json::Value =
        serde_json::from_str(include_str!("tests/cli_contracts/sources.json"))
            .expect("CLI capture metadata must be valid JSON");
    for provider in ["codex", "claude"] {
        let version = contracts[provider]["captured_version"]
            .as_str()
            .expect("Each CLI contract records its captured version");
        println!(
            "cargo:rustc-env={}_CLI_VERSION={version}",
            provider.to_uppercase()
        );
    }

    for source in SOURCES {
        println!("cargo:rerun-if-changed=src/{source}.c");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let output = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo supplies OUT_DIR"));
    let objects = SOURCES.map(|source| {
        let object = output.join(format!("{source}.o"));
        let compiled = Command::new("/usr/bin/clang")
            .args(["-Wall", "-Wextra", "-Werror", "-c"])
            .arg(format!("src/{source}.c"))
            .arg("-o")
            .arg(&object)
            .status()
            .expect("The macOS build requires clang");
        assert!(compiled.success(), "Could not compile src/{source}.c");
        object
    });
    let archived = Command::new("/usr/bin/ar")
        .arg("crs")
        .arg(output.join("libdarwin_observers.a"))
        .args(objects)
        .status()
        .expect("The macOS build requires ar");
    assert!(archived.success(), "Could not archive the Darwin observers");
    println!("cargo:rustc-link-search=native={}", output.display());
    println!("cargo:rustc-link-lib=static=darwin_observers");
}

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src/server_socket.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let output = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo supplies OUT_DIR"));
    let object = output.join("server_socket.o");
    let compiled = Command::new("/usr/bin/clang")
        .args([
            "-Wall",
            "-Wextra",
            "-Werror",
            "-c",
            "src/server_socket.c",
            "-o",
        ])
        .arg(&object)
        .status()
        .expect("The macOS build requires clang");
    assert!(
        compiled.success(),
        "Could not compile the Darwin socket observer"
    );
    let archived = Command::new("/usr/bin/ar")
        .arg("crs")
        .arg(output.join("libserver_socket.a"))
        .arg(object)
        .status()
        .expect("The macOS build requires ar");
    assert!(
        archived.success(),
        "Could not archive the Darwin socket observer"
    );
    println!("cargo:rustc-link-search=native={}", output.display());
    println!("cargo:rustc-link-lib=static=server_socket");
}

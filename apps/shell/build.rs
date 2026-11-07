// Embeds the page that scripts/build-web.sh writes to target/web. A checkout
// that has not built the page yet gets a placeholder, so Cargo checks and
// tests of the workspace still compile; the app build always builds the page
// first. Any change under target/web rebuilds the shell, so a stale page is
// never embedded.
use std::path::Path;

const COMMANDS: &[&str] = &[
    "core",
    "bootstrap",
    "ready",
    "set_status",
    "open_url",
    "open_path",
    "copy_text",
    "hide_window",
    "exit_app",
    "pick_folder",
    "pick_files",
    "show_menu",
    "notify",
    "notifications_seen",
    "paste_attachments",
    "defaults_get",
    "defaults_set",
    "open_privacy_settings",
    "log",
];

fn main() {
    // macOS ties folder access to the bundle ID and signature, so the shell
    // keeps product.json's ID; Tauri reads its own copy from tauri.conf.json.
    let product =
        std::fs::read_to_string("../../product.json").expect("product.json must be readable");
    let config =
        std::fs::read_to_string("tauri.conf.json").expect("tauri.conf.json must be readable");
    let id = |text: &str, key: &str| {
        let value: serde_json::Value = serde_json::from_str(text).expect("the file must be JSON");
        value[key].as_str().map(str::to_owned)
    };
    assert_eq!(
        id(&product, "bundle_id"),
        id(&config, "identifier"),
        "apps/shell/tauri.conf.json's identifier must match product.json's bundle_id"
    );
    // The main window's capability grants every command through this set.
    let set = std::fs::read_to_string("permissions/app.toml")
        .expect("permissions/app.toml must be readable");
    for command in COMMANDS {
        let permission = format!("\"allow-{}\"", command.replace('_', "-"));
        assert!(
            set.contains(&permission),
            "permissions/app.toml must grant {permission}"
        );
    }
    println!("cargo:rerun-if-changed=permissions/app.toml");
    println!("cargo:rerun-if-changed=../../product.json");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    let page = Path::new("../../target/web");
    if !page.join("index.html").exists() {
        std::fs::create_dir_all(page).expect("target/web must be writable");
        std::fs::write(
            page.join("index.html"),
            "<!doctype html><title>Bremen</title><p>Run scripts/build-web.sh to build the page.</p>",
        )
        .expect("target/web must be writable");
    }
    println!("cargo:rerun-if-changed=../../target/web");
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("the Tauri build configuration must be valid");
}

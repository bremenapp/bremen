//! Keeps the layers' dependency direction (docs/architecture.md): the shell
//! depends on the host alone among the workspace crates, the host on the core
//! alone, and the core on none but itself (its tests enable `test-support`).

/// Each app crate's manifest and the workspace crates it may depend on by path.
pub const LAYERS: &[(&str, &[&str])] = &[
    ("crates/app-core/Cargo.toml", &["."]),
    ("crates/app-desktop/Cargo.toml", &["../app-core"]),
    ("apps/shell/Cargo.toml", &["../../crates/app-desktop"]),
];

/// The `path` of every dependency in a manifest's dependency tables, with its line.
pub fn path_dependencies(manifest: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut in_dependencies = false;
    for (index, line) in manifest.lines().enumerate() {
        let line = line.trim();
        if line.starts_with('[') {
            in_dependencies = line.contains("dependencies");
            continue;
        }
        if !in_dependencies {
            continue;
        }
        if let Some(path) = path_value(line) {
            found.push((index + 1, path.to_owned()));
        }
    }
    found
}

// The quoted value of a `path` key in a dependency line, however it is spaced.
fn path_value(line: &str) -> Option<&str> {
    let mut rest = line;
    while let Some(at) = rest.find("path") {
        let before = rest[..at].chars().next_back();
        let after = rest[at + 4..].trim_start();
        rest = &rest[at + 4..];
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-') {
            continue;
        }
        if let Some(value) = after.strip_prefix('=').map(str::trim_start) {
            if let Some(quoted) = value.strip_prefix('"') {
                return quoted.split_once('"').map(|(path, _)| path);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_paths_only_from_dependency_tables() {
        let manifest = r#"
[lib]
path = "src/lib.rs"
[dependencies]
serde = "1"
[target.'cfg(target_os = "macos")'.dependencies]
app-core = { path = "../app-core" }
[dev-dependencies]
helper = { path = "../helper", version = "1" }
tight = {path="../tight"}
spaced = { version = "1", xpath = "no" }
"#;
        let paths: Vec<String> = path_dependencies(manifest)
            .into_iter()
            .map(|(_, path)| path)
            .collect();
        assert_eq!(paths, ["../app-core", "../helper", "../tight"]);
    }
}

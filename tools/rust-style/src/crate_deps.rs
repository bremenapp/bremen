//! Keeps the layers' dependency direction (docs/architecture.md): the host
//! depends on the core alone among the workspace crates, and the core on none.

/// Each app crate's manifest and the workspace crates it may depend on by path.
pub const LAYERS: &[(&str, &[&str])] = &[
    ("crates/sitta-core/Cargo.toml", &[]),
    ("crates/sitta-desktop/Cargo.toml", &["../sitta-core"]),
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
        if let Some((_, rest)) = line.split_once("path = \"") {
            if let Some((path, _)) = rest.split_once('"') {
                found.push((index + 1, path.to_owned()));
            }
        }
    }
    found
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
sitta-core = { path = "../sitta-core" }
[dev-dependencies]
helper = { path = "../helper", version = "1" }
"#;
        let paths: Vec<String> = path_dependencies(manifest)
            .into_iter()
            .map(|(_, path)| path)
            .collect();
        assert_eq!(paths, ["../sitta-core", "../helper"]);
    }
}

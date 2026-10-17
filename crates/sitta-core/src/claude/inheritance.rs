//! Let the native loader read instructions and skills without loading executable
//! settings. Skill activation remains a host-approved tool, including in helpers.
use super::*;
use std::{collections::BTreeSet, fs};

#[derive(Default)]
pub(super) struct Skills(
    BTreeMap<String, Vec<Source>>,
    BTreeMap<String, BTreeSet<String>>,
    Option<tempfile::TempDir>,
);
struct Source {
    path: PathBuf,
    digest: [u8; 32],
}
impl Skills {
    pub(super) fn update_catalog(&mut self, metadata: &Value, init: &Value) -> Result<()> {
        let rows = metadata
            .get("skills")
            .and_then(Value::as_array)
            .context("The Claude skill list is unavailable")?;
        self.1.clear();
        for row in rows {
            if row["state"] == "on" && matches!(row["source"].as_str(), Some("user" | "project")) {
                if let Some(name) = row["name"].as_str() {
                    // The dialog keeps the directory/file name even when the
                    // command uses a frontmatter display name. Both resolve to
                    // the same validated sources, including shadowed files.
                    for invocation in [Some(name), row["display_name"].as_str()]
                        .into_iter()
                        .flatten()
                    {
                        self.1
                            .entry(invocation.into())
                            .or_default()
                            .insert(name.into());
                    }
                }
            }
        }
        for row in rows
            .iter()
            .filter(|row| !matches!(row["source"].as_str(), Some("user" | "project")))
        {
            for name in [row["name"].as_str(), row["display_name"].as_str()]
                .into_iter()
                .flatten()
            {
                if let Some(ambiguous) = self.1.remove(name) {
                    self.1.retain(|_, sources| sources.is_disjoint(&ambiguous));
                }
            }
        }
        if let Some(commands) = init.get("commands").and_then(Value::as_array) {
            // user-invocable:false skills are absent from this command list
            // but remain available to the model in the skills dialog.
            let catalog = self.1.clone();
            let mut blocked = BTreeSet::new();
            for command in commands {
                let Some(name) = command["name"].as_str() else {
                    continue;
                };
                let aliases = command["aliases"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str);
                for invocation in std::iter::once(name).chain(aliases) {
                    if command["builtin"] == true || !catalog.contains_key(name) {
                        blocked.insert(invocation.to_owned());
                    } else {
                        let sources = self.1.entry(invocation.into()).or_default();
                        sources.extend(catalog[name].iter().cloned());
                        // An alias may also name another catalog entry. Do not
                        // guess which file the native resolver will select.
                        if let Some(other) = catalog.get(invocation) {
                            sources.extend(other.iter().cloned());
                        }
                    }
                }
            }
            self.1
                .retain(|name, sources| !blocked.contains(name) && sources.len() == 1);
        }
        Ok(())
    }
    pub(super) fn permits(&self, input: &Value) -> bool {
        if !input.as_object().is_some_and(|fields| {
            fields.iter().all(|(key, value)| {
                matches!(key.as_str(), "skill" | "args")
                    && value.as_str().is_some_and(|value| !has_commands(value))
            })
        }) {
            return false;
        }
        let Some(name) = input.get("skill").and_then(Value::as_str) else {
            return false;
        };
        // The sandbox exposes only validated source files. Let the CLI choose
        // between safe user/project definitions without reimplementing priority.
        // Any edit takes effect on reconnect, including a shadowed definition.
        self.1.get(name).is_some_and(|names| {
            names.len() == 1
                && names.iter().all(|name| {
                    self.0.get(name).is_some_and(|sources| {
                        !sources.is_empty()
                            && sources.iter().all(|source| {
                                fs::read(&source.path).is_ok_and(|bytes| {
                                    <[u8; 32]>::from(Sha256::digest(bytes)) == source.digest
                                })
                            })
                    })
                })
        })
    }
}

fn has_commands(source: &str) -> bool {
    source.split('!').skip(1).any(|tail| {
        tail.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
            .starts_with('`')
    })
}

fn safe_skill(bytes: &[u8]) -> Option<Option<String>> {
    let source = std::str::from_utf8(bytes).ok()?;
    // Native pre-processing can run these before ordinary Bash permission.
    if has_commands(source) {
        return None;
    }
    // Native Markdown loaders may strip a BOM or leading whitespace before
    // recognizing frontmatter. Do not mistake those headers for plain text.
    let source = source.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if !source.starts_with("---") {
        return Some(None);
    }
    let mut lines = source.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut yaml = String::new();
    let mut closed = false;
    for line in lines {
        if line == "---" {
            closed = true;
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    if !closed {
        return None;
    }
    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(&yaml).ok()?;
    let fields = value.as_mapping()?;
    // Reject execution-affecting and unknown fields, including YAML aliases
    // resolved by the parser. In particular, no model/effort/context/hooks or
    // permission grants may bypass the admitted assignment.
    if !fields.keys().all(|key| {
        key.as_str().is_some_and(|key| {
            matches!(
                key,
                "name"
                    | "description"
                    | "argument-hint"
                    | "disable-model-invocation"
                    | "user-invocable"
                    | "license"
                    | "compatibility"
                    | "metadata"
                    | "version"
            )
        })
    }) {
        return None;
    }
    match fields.get(serde_yaml_ng::Value::String("name".into())) {
        None => Some(None),
        Some(name) => Some(Some(name.as_str()?.to_owned())),
    }
}

fn quote(path: &Path) -> Result<String> {
    let path = path
        .to_str()
        .context("Claude instruction paths must be UTF-8")?;
    ensure!(
        !path.chars().any(char::is_control),
        "The Claude instruction path contains control characters"
    );
    Ok(serde_json::to_string(path)?)
}
fn rule(profile: &mut String, operation: &str, path: &Path) -> Result<()> {
    profile.push_str(&format!("(deny {operation} (subpath {}))\n", quote(path)?));
    if let Ok(real) = path.canonicalize() {
        if real != path {
            profile.push_str(&format!("(deny {operation} (subpath {}))\n", quote(&real)?));
        }
    }
    Ok(())
}

fn collect(
    directory: &Path,
    prefix: &str,
    commands: bool,
    skills: &mut Skills,
    visited: &mut BTreeSet<PathBuf>,
    profile: &mut String,
) -> Result<()> {
    let Ok(real) = directory.canonicalize() else {
        return Ok(());
    };
    if !visited.insert(real.clone()) {
        return Ok(());
    }
    rule(profile, "file-write*", &real)?;
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let name = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}:{name}")
        };
        if commands && path.is_dir() {
            collect(&path, &name, true, skills, visited, profile)?;
            continue;
        }
        let (file, fallback) = if commands {
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            (path.clone(), name.trim_end_matches(".md").to_owned())
        } else {
            (path.join("SKILL.md"), name)
        };
        let Ok(bytes) = fs::read(&file) else { continue };
        rule(profile, "file-write*", &file)?;
        // Protect a linked skill's supporting files as well as SKILL.md.
        if !commands {
            rule(profile, "file-write*", &path)?;
        }
        if safe_skill(&bytes).is_some() {
            skills.0.entry(fallback).or_default().push(Source {
                path: file,
                digest: Sha256::digest(bytes).into(),
            });
        } else {
            rule(profile, "file-read-data", &file)?;
        }
    }
    Ok(())
}

pub(super) fn configure(
    spec: &mut ProcessCommand,
    workspace: &Path,
    writes: bool,
) -> Result<Skills> {
    let home =
        PathBuf::from(std::env::var_os("HOME").context("The user home path is unavailable")?);
    let mut skills = configure_from(spec, workspace, &home)?;
    if !writes {
        let runtime = tempfile::Builder::new().prefix("sitta-claude-").tempdir()?;
        let path = runtime.path().canonicalize()?;
        // Keep normal authentication and instruction reads. The CLI can write
        // only its private runtime data; no-session-persistence is already set.
        let profile = spec.args[1].to_str().context("invalid sandbox profile")?;
        spec.args[1] = format!("{profile}\n(deny file-write*)\n(allow file-write* (subpath {}) (literal \"/dev/null\") (literal \"/dev/stderr\") (literal \"/dev/ptmx\") (regex #\"^/dev/ttys[0-9]+$\"))\n", quote(&path)?).into();
        for key in ["TMPDIR", "CLAUDE_CODE_TMPDIR"] {
            spec.env.insert(key.into(), path.as_os_str().into());
        }
        spec.env_remove.retain(|key| !spec.env.contains_key(key));
        skills.2 = Some(runtime);
    }
    Ok(skills)
}
fn configure_from(spec: &mut ProcessCommand, workspace: &Path, home: &Path) -> Result<Skills> {
    spec.args.retain(|arg| {
        !matches!(
            arg.to_str(),
            Some("--safe-mode" | "--restricted" | "--disable-slash-commands")
        )
    });
    let index = spec
        .args
        .iter()
        .position(|v| v == "--setting-sources")
        .context("missing settings sources")?;
    spec.args[index + 1] = "user,project,local".into();
    let mut profile = String::from(
        r#"(version 1)
(allow default)
(deny file-read-data (regex #"/\.[cC][lL][aA][uU][dD][eE]/settings(\.local)?\.json$"))
(deny file-read-data (regex #"/\.[cC][lL][aA][uU][dD][eE]/agents(/|$)"))
"#,
    );
    let workspace = workspace.canonicalize()?;
    let default_root = home.join(".claude");
    let user_root = spec
        .env
        .get(std::ffi::OsStr::new("CLAUDE_CONFIG_DIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| default_root.clone());
    let same_root = |left: &Path, right: &Path| {
        left == right
            || left
                .canonicalize()
                .ok()
                .zip(right.canonicalize().ok())
                .is_some_and(|(left, right)| left == right)
    };
    let separate_profile = !same_root(&user_root, &default_root);
    if separate_profile {
        // HOME is still available for ordinary references. Its default Claude
        // customizations must not become project ancestors of another account.
        for name in [
            "settings.json",
            "settings.local.json",
            "agents",
            "skills",
            "commands",
            "rules",
            "CLAUDE.md",
        ] {
            rule(&mut profile, "file-read*", &default_root.join(name))?;
            rule(&mut profile, "file-write*", &default_root.join(name))?;
        }
    }
    let mut roots = vec![user_root];
    roots.extend(
        workspace
            .ancestors()
            .map(|p| p.join(".claude"))
            .filter(|root| !separate_profile || !same_root(root, &default_root)),
    );
    let mut skills = Skills::default();
    let mut visited = BTreeSet::new();
    for root in &roots {
        // Prevent replacing a discovery root with a new symlink after its
        // executable configuration targets have been sealed. Session files
        // elsewhere under the user root remain writable by the native CLI.
        profile.push_str(&format!("(deny file-write* (literal {}))\n", quote(root)?));
        if let Ok(real) = root.canonicalize() {
            profile.push_str(&format!("(deny file-write* (literal {}))\n", quote(&real)?));
        }
        for file in ["settings.json", "settings.local.json", "agents"] {
            rule(&mut profile, "file-read-data", &root.join(file))?;
            rule(&mut profile, "file-write*", &root.join(file))?;
        }
        for name in ["skills", "commands", "rules", "CLAUDE.md"] {
            rule(&mut profile, "file-write*", &root.join(name))?;
        }
        collect(
            &root.join("skills"),
            "",
            false,
            &mut skills,
            &mut visited,
            &mut profile,
        )?;
        collect(
            &root.join("commands"),
            "",
            true,
            &mut skills,
            &mut visited,
            &mut profile,
        )?;
    }
    seal_catalog(&mut profile, &roots, &skills)?;
    let program = std::mem::replace(&mut spec.program, "/usr/bin/sandbox-exec".into());
    let args = std::mem::take(&mut spec.args);
    spec.args = vec!["-p".into(), profile.into(), program.into_os_string()];
    spec.args.extend(args);
    Ok(skills)
}

fn selectors(paths: impl IntoIterator<Item = PathBuf>, kind: &str) -> Result<String> {
    let mut selectors = BTreeSet::new();
    for path in paths {
        selectors.insert(format!("({kind} {})", quote(&path)?));
        if let Ok(real) = path.canonicalize() {
            selectors.insert(format!("({kind} {})", quote(&real)?));
        }
    }
    // An empty selector set matches no path.
    if selectors.is_empty() {
        return Ok("(require-all (literal \"/\") (require-not (literal \"/\")))".into());
    }
    Ok(format!(
        "(require-any {})",
        selectors.into_iter().collect::<Vec<_>>().join(" ")
    ))
}
fn seal_catalog(profile: &mut String, roots: &[PathBuf], skills: &Skills) -> Result<()> {
    let directories = selectors(
        roots
            .iter()
            .flat_map(|root| [root.join("skills"), root.join("commands")]),
        "subpath",
    )?;
    let skill_directories = selectors(roots.iter().map(|root| root.join("skills")), "subpath")?;
    let command_directories = selectors(roots.iter().map(|root| root.join("commands")), "subpath")?;
    let files = selectors(
        skills
            .0
            .values()
            .flatten()
            .map(|source| source.path.clone()),
        "literal",
    )?;
    // Native lazy discovery must not introduce an unvalidated definition with
    // the same name after approval metadata was read. Denying metadata also
    // prevents resolving an unknown symlink to an otherwise readable file.
    profile.push_str(&format!(
        r#"(deny file-read* (require-all
    (regex #"/\.[cC][lL][aA][uU][dD][eE]/([sS][kK][iI][lL][lL][sS]|[cC][oO][mM][mM][aA][nN][dD][sS])(/|$)") (require-not {directories})))
(deny file-read* (require-all
    (require-any
        (require-all {skill_directories} (regex #"/[sS][kK][iI][lL][lL]\.[mM][dD]$"))
        (require-all {command_directories} (regex #"\.[mM][dD]$")))
    (require-not {files})))
(deny file-write* (regex #"/\.[cC][lL][aA][uU][dD][eE]$"))
"#
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selected_profile_inherits_its_sources_without_default_home_customizations() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        // The default profile is also an ancestor of this project. It must not
        // reappear as a project source when another account is selected.
        let workspace = home.join("projects/repo");
        let default_root = home.join(".claude");
        let selected = temp.path().join("account-profile");
        let project_root = workspace.join(".claude");
        for root in [&default_root, &selected, &project_root] {
            fs::create_dir_all(root.join("skills/plain"))?;
            fs::create_dir_all(root.join("rules"))?;
            fs::create_dir_all(root.join("agents"))?;
            fs::write(root.join("CLAUDE.md"), "Original instructions")?;
            fs::write(root.join("rules/plain.md"), "Original rule")?;
            fs::write(
                root.join("skills/plain/SKILL.md"),
                "Read original references",
            )?;
            fs::write(root.join("agents/custom.md"), "Other agent")?;
        }
        let settings = temp.path().join("selected-settings.json");
        fs::write(&settings, "{}")?;
        std::os::unix::fs::symlink(&settings, selected.join("settings.json"))?;
        let mut spec = command(Path::new("/usr/bin/python3"), None, None)?;
        apply_profile(&mut spec, Some(&selected));
        let mut skills = configure_from(&mut spec, &workspace, &home)?;
        skills.update_catalog(
            &json!({"skills":[{"name":"plain","source":"user","state":"on"}]}),
            &json!({}),
        )?;
        assert_eq!(skills.0["plain"].len(), 2);
        assert!(skills.permits(&json!({"skill":"plain"})));
        fs::write(
            default_root.join("skills/plain/SKILL.md"),
            "Unselected edit",
        )?;
        assert!(skills.permits(&json!({"skill":"plain"})));
        let script = r#"
import sys
from pathlib import Path
selected, project, default, settings = map(Path, sys.argv[1:])
for root in [selected, project]:
 for name in ['CLAUDE.md', 'rules/plain.md', 'skills/plain/SKILL.md']:
  assert root.joinpath(name).read_text()
for path in [selected/'settings.json', settings, selected/'agents/custom.md',
             default/'CLAUDE.md', default/'rules/plain.md', default/'skills/plain/SKILL.md']:
 try: path.read_text()
 except PermissionError: pass
 else: raise AssertionError('unexpected customization read: '+str(path))
"#;
        let output = Command::new(&spec.program)
            .args(&spec.args[..3])
            .args(["-c", script])
            .args([&selected, &project_root, &default_root, &settings])
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::write(selected.join("skills/plain/SKILL.md"), "Selected edit")?;
        assert!(!skills.permits(&json!({"skill":"plain"})));
        Ok(())
    }

    #[test]
    fn skill_metadata_cannot_change_execution() {
        for metadata in [
            "model: opus",
            "effort: low",
            "context: fork",
            "hooks: {}",
            "allowed-tools: Bash",
            "unknown: true",
            "name: safe\nmodel: &m opus",
            "name: [invalid]",
        ] {
            assert!(
                safe_skill(format!("---\n{metadata}\n---\nRead the source.").as_bytes()).is_none(),
                "{metadata}"
            );
        }
        assert!(safe_skill(b"---\nname: plain\ndescription: |\n  Read sources\nmetadata: {author: someone}\n---\nRead reference.md").is_some());
        assert!(safe_skill(b"Read !`touch marker`").is_none());
        assert!(safe_skill(b"Read ! \n`touch marker`").is_none());
        assert!(safe_skill(b"---\nname: broken").is_none());
        for source in [
            "\u{feff}---\nmodel: other\n---\nRead",
            " \n\u{feff}---\ncontext: fork\n---\nRead",
            "---yaml\nmodel: other\n---\nRead",
        ] {
            assert!(safe_skill(source.as_bytes()).is_none());
        }
    }
    #[test]
    fn sandbox_reads_instructions_but_blocks_settings_aliases_and_skill_mutation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let workspace = temp.path().join("project");
        let root = workspace.join(".claude");
        fs::create_dir_all(root.join("skills/plain"))?;
        fs::create_dir_all(root.join("skills/unsafe"))?;
        fs::create_dir_all(&home)?;
        let instruction = workspace.join("CLAUDE.md");
        fs::write(&instruction, "Read original instructions")?;
        let settings = temp.path().join("external-settings.json");
        fs::write(&settings, "{}")?;
        std::os::unix::fs::symlink(&settings, root.join("settings.json"))?;
        let plain = root.join("skills/plain/SKILL.md");
        let unsafe_skill = root.join("skills/unsafe/SKILL.md");
        fs::write(&plain, "Read sources.")?;
        fs::write(&unsafe_skill, "---\nmodel: other\n---\nRead sources.")?;
        let mut spec = command(Path::new("/usr/bin/python3"), None, None)?;
        configure_from(&mut spec, &workspace, &home)?;
        let foreign = workspace.join("foreign/plain");
        fs::create_dir_all(&foreign)?;
        fs::write(
            foreign.join("SKILL.md"),
            "---\nmodel: other\n---\nUnvalidated",
        )?;
        let nested = workspace.join("nested/.ClAuDe");
        fs::create_dir_all(&nested)?;
        std::os::unix::fs::symlink(workspace.join("foreign"), nested.join("skills"))?;
        let late = root.join("skills/late");
        fs::create_dir_all(&late)?;
        std::os::unix::fs::symlink(foreign.join("SKILL.md"), late.join("SKILL.md"))?;
        let script = r#"
import sys
from pathlib import Path
instruction, settings, alias, plain, unsafe, nested, late = map(Path, sys.argv[1:])
assert instruction.read_text() == 'Read original instructions'
assert plain.read_text() == 'Read sources.'
for path in [settings, alias, unsafe, nested, late]:
 try: path.read_text()
 except PermissionError: pass
 else: raise AssertionError('unexpected read: '+str(path))
for path in [nested, late]:
 try: path.resolve(strict=True)
 except PermissionError: pass
 else: raise AssertionError('unvalidated alias resolved: '+str(path))
try: plain.write_text('changed')
except PermissionError: pass
else: raise AssertionError('skill changed')
"#;
        let output = Command::new(&spec.program)
            .args(&spec.args[..3])
            .args(["-c", script])
            .arg(instruction)
            .arg(settings)
            .arg(root.join("settings.json"))
            .arg(plain)
            .arg(unsafe_skill)
            .arg(nested.join("skills/plain/SKILL.md"))
            .arg(late.join("SKILL.md"))
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }
    #[test]
    fn native_skill_names_and_aliases_share_validated_sources() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let home = directory.path().join("home");
        let workspace = directory.path().join("project");
        let skill = workspace.join(".claude/skills/dir-original/SKILL.md");
        let hidden = workspace.join(".claude/skills/hidden-original/SKILL.md");
        let command_file = workspace.join(".claude/commands/original.md");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(skill.parent().unwrap())?;
        fs::create_dir_all(hidden.parent().unwrap())?;
        fs::create_dir_all(command_file.parent().unwrap())?;
        fs::write(
            &skill,
            "---\nname: skill-renamed\ndescription: Review skill\n---\nRead sources.",
        )?;
        fs::write(
            &command_file,
            "---\nname: renamed\ndescription: Review command\n---\nRead sources.",
        )?;
        fs::write(
            &hidden,
            "---\nname: hidden-renamed\ndescription: Read sources\nuser-invocable: false\n---\nRead sources.",
        )?;
        let mut spec = command(Path::new("/bin/echo"), None, None)?;
        let mut skills = configure_from(&mut spec, &workspace, &home)?;
        // Shapes returned by the supported official CLI 2.1.286. Command files
        // retain the filename; skill directories expose name as a display name
        // and keep their directory name as an invocation alias.
        let metadata = json!({"skills":[
            {"name":"dir-original","display_name":"skill-renamed","source":"project","state":"on","advertised":true},
            {"name":"hidden-original","display_name":"hidden-renamed","source":"project","state":"on","advertised":false},
            {"name":"original","display_name":"original","source":"project","state":"on","advertised":true}
        ]});
        let init = json!({"commands":[
            {"name":"skill-renamed","aliases":["dir-original"]},
            {"name":"original"}
        ]});
        skills.update_catalog(&metadata, &init)?;
        for name in [
            "dir-original",
            "skill-renamed",
            "hidden-original",
            "hidden-renamed",
            "original",
        ] {
            assert!(skills.permits(&json!({"skill":name})), "{name}");
        }
        assert!(!skills.permits(&json!({"skill":"renamed"})));

        let mut collision = metadata.clone();
        collision["skills"].as_array_mut().unwrap().push(json!({
            "name":"external","display_name":"skill-renamed","source":"plugin","state":"on"
        }));
        let mut extra_alias = init.clone();
        extra_alias["commands"][0]["aliases"] = json!(["dir-original", "third-alias"]);
        skills.update_catalog(&collision, &extra_alias)?;
        assert!(!skills.permits(&json!({"skill":"skill-renamed"})));
        assert!(!skills.permits(&json!({"skill":"dir-original"})));
        assert!(!skills.permits(&json!({"skill":"third-alias"})));
        let mut alias_collision = init.clone();
        alias_collision["commands"][1]["aliases"] = json!(["dir-original"]);
        skills.update_catalog(&metadata, &alias_collision)?;
        assert!(!skills.permits(&json!({"skill":"dir-original"})));
        assert!(skills.permits(&json!({"skill":"skill-renamed"})));
        assert!(skills.permits(&json!({"skill":"original"})));
        skills.update_catalog(
            &metadata,
            &json!({"commands":[{
                "name":"skill-renamed","aliases":["dir-original"],"builtin":true
            }]}),
        )?;
        assert!(!skills.permits(&json!({"skill":"skill-renamed"})));
        assert!(!skills.permits(&json!({"skill":"dir-original"})));

        skills.update_catalog(&metadata, &init)?;
        fs::write(&skill, "changed")?;
        assert!(!skills.permits(&json!({"skill":"skill-renamed"})));
        assert!(!skills.permits(&json!({"skill":"dir-original"})));
        assert!(skills.permits(&json!({"skill":"original"})));
        Ok(())
    }

    #[test]
    fn skills_keep_original_paths_and_reject_changes_or_builtin_names() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let home = directory.path().join("home");
        let workspace = directory.path().join("project");
        let user = home.join(".claude/skills/plain");
        fs::create_dir_all(&user)?;
        fs::create_dir_all(&workspace)?;
        let file = user.join("SKILL.md");
        fs::write(
            &file,
            "---\nname: plain\ndescription: Read\n---\nRead reference.md",
        )?;
        let mut spec = command(Path::new("/bin/echo"), None, None)?;
        let mut skills = configure_from(&mut spec, &workspace, &home)?;
        skills.update_catalog(
            &json!({"skills":[{"name":"plain","source":"user","state":"on","advertised":true}]}),
            &json!({}),
        )?;
        assert!(skills.permits(&json!({"skill":"plain"})));
        skills.update_catalog(
            &json!({"skills":[{"name":"plain","source":"user","state":"on","advertised":false}]}),
            &json!({}),
        )?;
        assert!(skills.permits(&json!({"skill":"plain"})));
        assert!(!skills.permits(&json!({"skill":"unknown"})));
        assert!(!skills.permits(&json!({"skill":"plain", "args":"!`touch marker`"})));
        assert!(!skills.permits(&json!({"skill":"plain", "model":"other"})));
        fs::write(&file, "changed")?;
        assert!(!skills.permits(&json!({"skill":"plain"})));
        let project = workspace.join(".claude/skills/plain");
        fs::create_dir_all(&project)?;
        fs::write(project.join("SKILL.md"), "Read source.")?;
        let mut spec = command(Path::new("/bin/echo"), None, None)?;
        let mut skills = configure_from(&mut spec, &workspace, &home)?;
        skills.update_catalog(
            &json!({"skills":[{"name":"plain","source":"user","state":"on","advertised":true}]}),
            &json!({}),
        )?;
        assert!(skills.permits(&json!({"skill":"plain"})));
        skills.update_catalog(
            &json!({"skills":[{"name":"plain","source":"user","state":"on","advertised":true}]}),
            &json!({"commands":[{"name":"plain","builtin":true}]}),
        )?;
        assert!(!skills.permits(&json!({"skill":"plain"})));
        Ok(())
    }
}

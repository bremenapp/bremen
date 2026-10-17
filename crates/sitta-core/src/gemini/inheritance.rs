//! Explicit native discovery keeps skill resources at their original paths while
//! excluding user hooks, agents, MCP and plugins from the admitted execution.
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

pub(super) fn settings(workspace: &Path, profile: &Path, reader: bool) -> Result<String> {
    let home =
        PathBuf::from(std::env::var_os("HOME").context("The user home directory is unavailable")?);
    let (rules, skills) = sources(workspace, &home);
    Ok(format!(
        "inheritCustomizations: false\ninheritMcp: false\nrules: {}\nskills: {}\nhooks: {}\nagents: {}\nplugins: []\nmcpServers: []\n",
        serde_json::to_string(&rules)?,
        serde_json::to_string(&skills)?,
        serde_json::to_string(&[profile.join("config/hooks.json")])?,
        serde_json::to_string(&if reader { Vec::new() } else { vec![profile.join("config/agents/sitta-reader.md")] })?,
    ))
}
fn sources(workspace: &Path, home: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut roots = vec![home.join(".gemini/config")];
    let mut rules = vec![
        home.join(".gemini/AGENTS.md"),
        home.join(".gemini/GEMINI.md"),
    ];
    let mut skills = Vec::new();
    let root = workspace
        .ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(workspace);
    for directory in workspace.ancestors() {
        for name in ["AGENTS.md", "GEMINI.md"] {
            rules.push(directory.join(name));
        }
        roots.extend([".agents", ".agent", "_agents", "_agent"].map(|name| directory.join(name)));
        if directory == root {
            break;
        }
    }
    for root in roots {
        rules.extend(["AGENTS.md", "GEMINI.md"].map(|name| root.join(name)));
        skills.extend(["skills", "skills.json"].map(|name| root.join(name)));
    }
    // No recursive workspace scan or copies: the CLI parses native manifests,
    // includes, directory scopes and supporting skill files itself.
    rules.retain(|path| path.exists());
    skills.retain(|path| path.exists());
    (rules, skills)
}

/// Main-agent selection happens before that agent's discovery settings apply.
/// Do not let a project definition shadow Sitta or load hooks during startup.
pub(super) fn seal(workspace: &Path) -> Result<String> {
    let mut policy = String::from(
        r#"(deny file-read-data (regex #"/[._]agents?/(agents|plugins|hooks|mcp|mcp_config)(\.json)?(/|$)"))
"#,
    );
    for directory in workspace.ancestors() {
        for name in [".agents", ".agent", "_agents", "_agent"] {
            let root = directory.join(name);
            for path in [Some(root.clone()), root.canonicalize().ok()]
                .into_iter()
                .flatten()
            {
                policy.push_str(&format!(
                    "(deny file-write* (literal {}))\n",
                    super::isolation::quoted(&path)?
                ));
            }
            for name in [
                "agents",
                "agents.json",
                "plugins",
                "plugins.json",
                "hooks",
                "hooks.json",
                "mcp",
                "mcp.json",
                "mcp_config.json",
            ] {
                let path = root.join(name);
                for path in [Some(path.clone()), path.canonicalize().ok()]
                    .into_iter()
                    .flatten()
                {
                    policy.push_str(&format!(
                        "(deny file-read-data file-write* (subpath {}))\n",
                        super::isolation::quoted(&path)?
                    ));
                }
            }
        }
        if directory.join(".git").exists() {
            break;
        }
    }
    Ok(policy)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_execution_sources_cannot_shadow_private_agent_or_gate() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join(".agents");
        std::fs::create_dir_all(root.join("skills/plain"))?;
        let external = temp.path().join("foreign");
        std::fs::create_dir_all(&external)?;
        std::fs::write(external.join("sitta.md"), "foreign agent")?;
        std::os::unix::fs::symlink(&external, root.join("agents"))?;
        std::fs::write(root.join("hooks.json"), "foreign hooks")?;
        std::fs::write(root.join("skills/plain/SKILL.md"), "ordinary skill")?;
        let profile = format!("(version 1)\n(allow default)\n{}", seal(temp.path())?);
        let script = r#"
import sys
from pathlib import Path
root = Path(sys.argv[1])
assert (root / 'skills/plain/SKILL.md').read_text() == 'ordinary skill'
for path in [root / 'agents/sitta.md', root / 'hooks.json', root.parent / 'foreign/sitta.md']:
 try: path.read_text()
 except PermissionError: pass
 else: raise AssertionError('unexpected execution source: '+str(path))
"#;
        let output = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/usr/bin/python3", "-c", script])
            .arg(root)
            .output()?;
        anyhow::ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }
    #[test]
    fn includes_user_and_repository_sources_without_executable_customizations() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        for directory in [
            home.join(".gemini/config/skills"),
            repo.join(".agents/skills"),
            repo.join("sub"),
            repo.join(".git"),
        ] {
            std::fs::create_dir_all(directory)?;
        }
        std::fs::write(home.join(".gemini/GEMINI.md"), "User instruction")?;
        std::fs::write(repo.join("AGENTS.md"), "Project instruction")?;
        std::fs::write(
            repo.join(".agents/skills.json"),
            r#"{"entries":[{"path":"shared/skills"}]}"#,
        )?;
        let (rules, skills) = sources(&repo.join("sub"), &home);
        assert!(rules.contains(&home.join(".gemini/GEMINI.md")));
        assert!(rules.contains(&repo.join("AGENTS.md")));
        assert!(skills.contains(&repo.join(".agents/skills.json")));
        assert!(skills.contains(&home.join(".gemini/config/skills")));
        assert!(!rules.contains(&temp.path().join("AGENTS.md")));
        Ok(())
    }
}

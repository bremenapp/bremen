use super::protocol;
use crate::provider_io;
use crate::provider_io::{JsonLines, RPC_WAIT};
use crate::supervisor::ProcessCommand;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;
use tempfile::TempDir;

pub(super) struct Profile {
    runtime: TempDir,
    pub root: PathBuf,
    pub cwd: PathBuf,
    executable: PathBuf,
    sandbox: String,
    git_environment: std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
    pub(super) native: bool,
    pub(super) allow_credits: bool,
    /// The user's settings turned on the CLI's terminal sandbox.
    pub(super) terminal_sandbox_replaced: bool,
}
pub(super) fn quoted(path: &Path) -> Result<String> {
    let value = path
        .to_str()
        .context("The Antigravity path must be UTF-8")?;
    ensure!(
        !value.chars().any(char::is_control),
        "The Antigravity path contains control characters"
    );
    Ok(serde_json::to_string(value)?)
}
/// Sitta's task rules as a global rule file of the private profile. The
/// `always_on` trigger puts the whole content in the system prompt on every
/// turn; a file without valid frontmatter is silently discarded by the CLI.
pub(super) fn rule_file(rules: &str) -> String {
    format!("---\ntrigger: always_on\ndescription: Sitta task rules for this role.\n---\n{rules}\n")
}

pub(super) fn sandbox(executable: &Path, root: &Path) -> Result<String> {
    // Settings, agents, hooks and MCP definitions remain read-only even to agy.
    // Children inherit the profile. No shell/browser/editor executable is allowed.
    Ok(format!(
        r#"(version 1)
(allow default)
(deny file-write*)
(allow file-write* (subpath {}) (literal "/dev/null") (literal "/dev/stderr"))
(deny file-write* (subpath {}) (literal {}) (literal {}) (literal {}) (subpath {}))
(deny process-exec)
(allow process-exec (literal {}) (literal "/usr/bin/security"))
"#,
        quoted(root)?,
        quoted(&root.join("config"))?,
        quoted(&root.join("antigravity-cli/settings.json"))?,
        quoted(root)?,
        quoted(&root.join("antigravity-cli"))?,
        quoted(&root.join("workspace"))?,
        quoted(executable)?
    ))
}
pub(super) fn native_sandbox(
    root: &Path,
    workspace: &Path,
    writes: bool,
    git_metadata: &[PathBuf],
) -> Result<String> {
    use std::fmt::Write as _;

    let write_workspace = if writes {
        let mut allowed = format!("(allow file-write* (subpath {}))", quoted(workspace)?);
        for path in git_metadata {
            write!(allowed, "\n(allow file-write* (subpath {}))", quoted(path)?)
                .expect("Writing to a String cannot fail");
        }
        allowed
    } else {
        String::new()
    };
    Ok(format!(
        r#"(version 1)
(allow default)
(deny file-write*)
(allow file-write* (subpath {}) (literal "/dev/null") (literal "/dev/stderr") (literal "/dev/ptmx") (regex #"^/dev/ttys[0-9]+$"))
{}
(deny file-write* (subpath {}) (literal {}) (literal {}) (literal {}) (subpath {}))
{}
"#,
        quoted(root)?,
        write_workspace,
        quoted(&root.join("config"))?,
        quoted(&root.join("antigravity-cli/settings.json"))?,
        quoted(root)?,
        quoted(&root.join("antigravity-cli"))?,
        quoted(&root.join("workspace"))?,
        crate::supervisor::SIGNALS
    ))
}
impl Profile {
    fn role_config(&self) -> Result<Value> {
        let path = self.root.join("config/mcp_config.json");
        let mut config: Value = match fs::read(&path) {
            Ok(bytes) => {
                ensure!(
                    bytes.len() <= 1024 * 1024,
                    "Antigravity MCP configuration is too large"
                );
                if bytes.iter().all(u8::is_ascii_whitespace) {
                    json!({})
                } else {
                    serde_json::from_slice(&bytes)?
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({"mcpServers":{}}),
            Err(error) => return Err(error.into()),
        };
        config
            .as_object_mut()
            .context("Invalid Antigravity MCP configuration")?
            .entry("mcpServers")
            .or_insert_with(|| json!({}));
        let servers = config
            .get_mut("mcpServers")
            .and_then(Value::as_object_mut)
            .context("Invalid Antigravity MCP configuration")?;
        ensure!(
            !servers.contains_key(crate::role_tools::SERVER),
            "A user MCP server conflicts with Sitta's team server name"
        );
        Ok(config)
    }
    /// Overlay only the MCP document in the private profile; never write
    /// through the inherited symlink into the user's configuration.
    pub fn role_server(&self, server: &crate::role_tools::http::Server) -> Result<()> {
        let path = self.root.join("config/mcp_config.json");
        let mut config = self.role_config()?;
        let servers = config["mcpServers"]
            .as_object_mut()
            .expect("role_config validates the server map");
        servers.insert(
            crate::role_tools::SERVER.into(),
            json!({"serverUrl":server.url()}),
        );
        if fs::symlink_metadata(&path).is_ok() {
            fs::remove_file(&path)?;
        }
        fs::write(path, serde_json::to_vec(&config)?)?;
        Ok(())
    }
    pub fn verify_role_configuration(&self) -> Result<()> {
        // User MCP configuration can change independently of the executable rehearsal.
        self.role_config().map(drop)
    }
    pub fn verify_role_server(
        &self,
        server: &crate::role_tools::http::Server,
        model: &str,
        expected_account: &str,
    ) -> Result<()> {
        // /mcp opens an interactive view and fails in print mode. An empty
        // stream initializes MCP without sending a user frame or model turn.
        self.verify_stream(model, expected_account)?;
        ensure!(
            server.listed(),
            "Antigravity did not list the Sitta team tools"
        );
        Ok(())
    }

    pub fn protect_other_profiles(&mut self, storage: &Path) -> Result<()> {
        use std::fmt::Write as _;

        writeln!(
            self.sandbox,
            "(deny file-write* (require-all (subpath {}) (require-not (subpath {}))))",
            quoted(storage)?,
            quoted(&self.root)?
        )
        .expect("Writing to a String cannot fail");
        writeln!(
            self.sandbox,
            "(deny file-write* (literal {}) (literal {}))",
            quoted(&self.root)?,
            quoted(&self.root.join("antigravity-cli"))?
        )
        .expect("Writing to a String cannot fail");
        Ok(())
    }
    /// Current settings and resolved hooks are checked even after a cached rehearsal.
    pub fn verify_inherited_settings(&mut self, expected_account: &str) -> Result<()> {
        // User hooks can prevent the CLI from applying our observer without changing its binary.
        let workspace = self.cwd.clone();
        // Metadata resolves hook definitions without invoking them or opening an approval channel.
        self.configure_native(&workspace, false, None, expected_account, None)?;
        let (account, settings) = self.metadata("config")?;
        ensure!(
            account == expected_account,
            "The Antigravity account changed while reading settings"
        );
        protocol::settings_with_credits(&settings, true, self.allow_credits)
    }

    /// Native execution inherits user configuration and adds a lifecycle observer.
    /// `rules` is the task rule file the profile's global rules carry for
    /// every turn; the model-free connection check passes none.
    pub fn enable_native(
        &mut self,
        workspace: &Path,
        writes: bool,
        git: Option<&crate::git_protection::GitProtection>,
        expected_account: &str,
        rules: Option<&str>,
    ) -> Result<super::bridge::Bridge> {
        let socket = self.runtime.path().canonicalize()?.join("g");
        let bridge = super::bridge::Bridge::bind(&socket)?;
        self.configure_native(workspace, writes, git, expected_account, rules)?;
        Ok(bridge)
    }

    fn configure_native(
        &mut self,
        workspace: &Path,
        writes: bool,
        git: Option<&crate::git_protection::GitProtection>,
        expected_account: &str,
        rules: Option<&str>,
    ) -> Result<()> {
        use std::fmt::Write as _;

        let workspace = workspace.canonicalize()?;
        let runtime_root = self.runtime.path().canonicalize()?;
        let socket = runtime_root.join("g");
        fs::write(
            self.root.join("config/gate.sh"),
            super::bridge::script(&socket)?,
        )?;
        let command = format!(
            "/bin/sh '{}'",
            self.root
                .join("config/gate.sh")
                .display()
                .to_string()
                .replace('\'', "'\\''")
        );
        // The CLI requires a hook timeout. Expiry fails closed and does not cap
        // the task or the running command; the host keeps cancellation active.
        let handler = json!({"type":"command","command":command,"timeout":86400});
        let post_command = format!("{command} post");
        let post_handler = json!({"type":"command","command":post_command,"timeout":86400});
        let (mut hooks, terminal_sandbox) =
            super::inheritance::inherit(&self.root, self.allow_credits, rules)?;
        self.terminal_sandbox_replaced = terminal_sandbox;
        let hooks_object = hooks.as_object_mut().context("Invalid Antigravity hooks")?;
        ensure!(
            !hooks_object.contains_key("sitta-gate"),
            "A user hook conflicts with Bremen's lifecycle observer name"
        );
        hooks_object.insert(
            "sitta-gate".into(),
            json!({
                "PreToolUse":[{"matcher":"*","hooks":[handler]}],
                "PostToolUse":[{"matcher":"*","hooks":[post_handler]}],
                "Stop":[handler]
            }),
        );
        fs::write(
            self.root.join("config/hooks.json"),
            serde_json::to_vec(&hooks)?,
        )?;
        self.sandbox = native_sandbox(
            &self.root,
            &workspace,
            writes,
            git.map_or(&[], |g| g.metadata.as_slice()),
        )?;
        if let Some(git) = git {
            self.sandbox.push_str(&git.seatbelt()?);
            let mut spec = ProcessCommand::new((&self.executable).into());
            git.environment(&mut spec)?;
            self.git_environment = spec.env;
        }
        writeln!(
            self.sandbox,
            "(deny file-write* (literal {}) (literal {}))",
            quoted(&socket)?,
            quoted(&runtime_root)?
        )
        .expect("Writing to a String cannot fail");
        self.cwd = workspace;
        fs::create_dir_all(self.root.join("tmp"))?;
        self.native = true;
        let (account, data) = self
            .metadata("hooks")
            .context("Failed to query Antigravity approval hooks")?;
        // /hooks is metadata-only, and reports the resolved actions, source and
        // enabled state rather than merely echoing a settings file.
        let mut expected = json!({"hooks":[{
            "name":"sitta-gate","enabled":true,"source":self.root.join("config/hooks.json"),
            "actions":[
                {"event":"PreToolUse","matcher":"*","type":"command","command":command,"timeout_seconds":86400},
                {"event":"PostToolUse","matcher":"*","type":"command","command":post_command,"timeout_seconds":86400},
                {"event":"Stop","type":"command","command":command,"timeout_seconds":86400}
            ]
        }]});
        let mut observed = data
            .get("hooks")
            .and_then(Value::as_array)
            .and_then(|hooks| hooks.iter().find(|hook| hook["name"] == "sitta-gate"))
            .cloned()
            .context("Antigravity lifecycle observer is unavailable")?;
        for value in [&mut observed, &mut expected["hooks"][0]] {
            if let Some(actions) = value.get_mut("actions").and_then(Value::as_array_mut) {
                actions.sort_by_cached_key(Value::to_string);
            }
        }
        ensure!(
            observed == expected["hooks"][0],
            "Antigravity did not apply the lifecycle observer configuration"
        );
        ensure!(
            account == expected_account,
            "The Antigravity account changed while querying hooks"
        );
        Ok(())
    }
    #[cfg(test)]
    pub fn try_new(executable: &Path) -> Result<Self> {
        Self::with_credits(executable, false)
    }
    pub fn with_credits(executable: &Path, allow_credits: bool) -> Result<Self> {
        ensure!(
            executable.is_absolute(),
            "The Antigravity executable path must be absolute"
        );
        let executable = executable.canonicalize()?;
        let directory = tempfile::Builder::new().prefix("sitta-gemini-").tempdir()?;
        let root = directory.path().canonicalize()?;
        Self::prepare(executable, allow_credits, directory, root)
    }
    /// A dedicated metadata profile is prepared once, including migration of existing accounts.
    pub fn usage(executable: &Path, root: PathBuf) -> Result<Self> {
        if !root.try_exists()? {
            return Self::persistent(executable, false, root, false);
        }
        ensure!(
            root.canonicalize()? == root,
            "The Antigravity profile path changed"
        );
        let executable = executable.canonicalize()?;
        Ok(Self {
            runtime: tempfile::Builder::new().prefix("sitta-agy-").tempdir()?,
            cwd: root.join("workspace"),
            sandbox: sandbox(&executable, &root)?,
            root,
            executable,
            git_environment: Default::default(),
            native: false,
            allow_credits: false,
            terminal_sandbox_replaced: false,
        })
    }
    pub fn persistent(
        executable: &Path,
        allow_credits: bool,
        root: PathBuf,
        resume: bool,
    ) -> Result<Self> {
        if resume {
            ensure!(root.is_dir(), "The saved Antigravity profile is missing");
        } else {
            ensure!(
                !root.try_exists()?,
                "The Antigravity profile already exists"
            );
            super::session::private_directory(&root)?;
        }
        ensure!(
            root.canonicalize()? == root,
            "The Antigravity profile path changed"
        );
        let directory = tempfile::Builder::new().prefix("sitta-agy-").tempdir()?;
        Self::prepare(executable.canonicalize()?, allow_credits, directory, root)
    }
    fn prepare(
        executable: PathBuf,
        allow_credits: bool,
        directory: TempDir,
        root: PathBuf,
    ) -> Result<Self> {
        // Rebuild only Sitta-owned configuration. The CLI's data stays in place.
        let config = root.join("config");
        if config.symlink_metadata().is_ok() {
            ensure!(
                config.canonicalize()? == config,
                "The Antigravity configuration path changed"
            );
            fs::remove_dir_all(&config)?;
        }
        for name in ["AGENTS.md", "GEMINI.md"] {
            match fs::remove_file(root.join(name)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        let cwd = root.join("workspace");
        for path in [
            &cwd,
            &root.join("config/agents"),
            &root.join("config/projects"),
            &root.join("antigravity-cli"),
        ] {
            fs::create_dir_all(path)?;
        }
        ensure!(
            root.join("antigravity-cli").canonicalize()? == root.join("antigravity-cli"),
            "The Antigravity data path changed"
        );
        let settings = root.join("antigravity-cli/settings.json");
        if let Ok(metadata) = fs::symlink_metadata(&settings) {
            ensure!(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                "The Antigravity settings path changed"
            );
        }
        fs::write(
            root.join("antigravity-cli/settings.json"),
            serde_json::to_vec(&json!({
                "useG1Credits":allow_credits,"toolPermission":"strict",
                "permissions":{"deny":["command(*)","unsandboxed(*)","write_file(*)","read_url(*)","mcp(*)","execute_url(*)"]}
            }))?,
        )?;
        fs::write(root.join("config/mcp_config.json"), "{\"mcpServers\":{}}")?;
        fs::write(root.join("config/hooks.json"), "{}")?;
        fs::write(
            root.join("config/projects/default-cli-project.json"),
            r#"{"id":"default-cli-project","name":"Sitta","projectResources":{}}"#,
        )?;
        fs::write(root.join("config/agents/sitta.md"), "---\nname: sitta\ndescription: Metadata connection.\nmainAgent: true\nsubagent: false\nmodel: inherit\ntools: []\n---\n")?;
        let sandbox = sandbox(&executable, &root)?;
        Ok(Self {
            git_environment: Default::default(),
            runtime: directory,
            root,
            cwd,
            executable,
            sandbox,
            native: false,
            allow_credits,
            terminal_sandbox_replaced: false,
        })
    }
    pub fn command(&self, args: &[String]) -> ProcessCommand {
        let mut command = ProcessCommand::new("/usr/bin/sandbox-exec".into());
        command.args = vec![
            "-p".into(),
            self.sandbox.clone().into(),
            self.executable.as_os_str().into(),
            format!("--gemini_dir={}", self.root.display()).into(),
            "--app_data_dir=antigravity-cli".into(),
            "--log-file".into(),
            "/dev/stderr".into(),
        ];
        command.args.extend(args.iter().map(Into::into));
        command.working_directory = Some(self.cwd.clone());
        command.env_remove = std::env::vars_os()
            .filter_map(|(key, _)| {
                let name = key.to_string_lossy();
                ([
                    "GOOGLE_",
                    "GEMINI_",
                    "AGY_",
                    "ANTIGRAVITY_",
                    "CCPA_",
                    "OPENAI_",
                    "ANTHROPIC_",
                    "DYLD_",
                ]
                .iter()
                .any(|p| name.starts_with(p)))
                .then_some(key)
            })
            .collect();
        if self.native {
            command.env_remove.retain(|key| {
                let name = key.to_string_lossy();
                name.starts_with("DYLD_")
                    || matches!(
                        name.as_ref(),
                        "GOOGLE_API_KEY"
                            | "GEMINI_API_KEY"
                            | "GOOGLE_GENAI_USE_VERTEXAI"
                            | "AGY_MODEL_PROVIDER"
                    )
            });
        }
        command
            .env
            .insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into());
        if self.native {
            command
                .env
                .insert("TMPDIR".into(), self.root.join("tmp").into_os_string());
        }
        command.env.extend(self.git_environment.clone());
        command
    }
    pub fn version(&self) -> Result<String> {
        let (_, frames) = self.read(&["--version".into()], true, false)?;
        ensure!(frames.len() == 1, "Invalid Antigravity version metadata");
        let value = frames[0].as_str().context("Missing Antigravity version")?;
        Ok(crate::providers::compatibility::version_token(value)
            .context("Invalid Antigravity version")?
            .to_owned())
    }

    /// The stream opens and closes without a user frame or a model turn.
    pub fn verify_stream(&self, model: &str, expected_account: &str) -> Result<()> {
        let (account, frames) = self.read(
            &[
                "--model".into(),
                model.into(),
                "--input-format".into(),
                "stream-json".into(),
                "--output-format".into(),
                "stream-json".into(),
                "--print-timeout".into(),
                "0".into(),
                "-p".into(),
                "".into(),
            ],
            false,
            true,
        )?;
        ensure!(
            account.as_deref() == Some(expected_account),
            "Antigravity stream account changed"
        );
        ensure!(frames.len() == 1, "Unexpected Antigravity startup events");
        let init = &frames[0];
        ensure!(
            init["event"] == "init"
                && init.pointer("/init/model").and_then(Value::as_str) == Some(model)
                && init.pointer("/init/cwd").and_then(Value::as_str) == self.cwd.to_str()
                && init.pointer("/init/json_schema").is_none_or(Value::is_null)
                && init
                    .get("conversation_id")
                    .and_then(Value::as_str)
                    .is_some_and(|v| !v.is_empty()),
            "Antigravity stream settings were not applied"
        );
        Ok(())
    }
    pub fn metadata(&self, name: &str) -> Result<(String, Value)> {
        let (account, mut frames) = self.read(
            &[
                "--output-format".into(),
                "json".into(),
                "-p".into(),
                format!("/{name}"),
            ],
            false,
            true,
        )?;
        ensure!(
            frames.len() == 1,
            "The Antigravity query response count does not match"
        );
        let value = frames.remove(0);
        ensure!(
            value["status"] == "SUCCESS"
                && value.pointer("/command/name").and_then(Value::as_str) == Some(name)
                && value["num_turns"] == 0,
            "The Antigravity metadata query failed"
        );
        Ok((
            account.context("Could not verify the Antigravity query account")?,
            value["command"]["data"].clone(),
        ))
    }
    pub fn models(
        &self,
    ) -> Result<(
        String,
        Vec<String>,
        crate::providers::ModelCatalogDiagnostics,
    )> {
        let (account, frames) = self.read(&["models".into()], true, true)?;
        let account = account.context("Could not verify the Antigravity model query account")?;
        let (models, report) = protocol::model_catalog(&frames)?;
        Ok((account, models, report))
    }
    fn read(
        &self,
        args: &[String],
        text: bool,
        account_required: bool,
    ) -> Result<(Option<String>, Vec<Value>)> {
        let spec = self.command(args);
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .envs(&spec.env)
            .current_dir(&self.cwd)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for key in &spec.env_remove {
            command.env_remove(key);
        }
        let child = crate::providers::metadata_probe::spawn(&mut command)
            .context("Could not start the Antigravity query")?;
        let mut guard = MetadataProcess(Some(child));
        let child = guard
            .0
            .as_mut()
            .expect("The process guard owns the child until cleanup completes");
        let mut wire = JsonLines::try_new(
            child
                .stdin
                .take()
                .context("Antigravity input is unavailable")?,
            child
                .stdout
                .take()
                .context("Antigravity output is unavailable")?,
            child
                .stderr
                .take()
                .context("Antigravity error output is unavailable")?,
        )?;
        wire.observe_diagnostics(protocol::diagnostic);
        if text {
            wire.read_text_lines();
        }
        wire.close_input();
        let deadline = Instant::now() + RPC_WAIT;
        let mut account = None;
        let mut frames = Vec::new();
        loop {
            match wire.next(deadline.saturating_duration_since(Instant::now())) {
                Ok(Some(v)) if v.get("event").and_then(Value::as_str) == Some("sitta_account") => {
                    protocol::same_account(&mut account, &v)?;
                }
                Ok(Some(v)) => {
                    ensure!(
                        frames.len() < 256,
                        "The Antigravity query response is too large"
                    );
                    frames.push(v);
                }
                Ok(None) => {}
                Err(_) if wire.output_closed() => break,
                Err(e) => return Err(e),
            }
            if Instant::now() >= deadline {
                return Err(provider_io::protocol_failure(
                    "The Antigravity query timed out",
                ));
            }
        }
        // EOF of stdout may precede the last diagnostic chunk. Drain both pipes
        // before accepting an account snapshot (the shared transport handles it).
        ensure!(
            !account_required || account.is_some(),
            "The Antigravity query account is missing"
        );
        let child = guard
            .0
            .as_mut()
            .expect("The process guard owns the child until cleanup completes");
        loop {
            if let Some(status) = crate::supervisor::peek_exit(child)? {
                ensure!(status.success(), "The Antigravity query process failed");
                if crate::supervisor::utility_group_stopped(child)? {
                    child.wait()?;
                    break;
                }
            }
            if Instant::now() >= deadline {
                return Err(provider_io::protocol_failure(
                    "Timed out waiting for the Antigravity query to exit",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        guard.0.take();
        Ok((account, frames))
    }
}
struct MetadataProcess(Option<Child>);
impl Drop for MetadataProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            // Keep the leader unreaped until its group has been signalled;
            // a failed metadata process can leave children after it exits.
            if crate::supervisor::peek_exit(&child).is_ok() {
                // SAFETY: kill takes no pointers. The unreaped child or verified process
                // identity still anchors this owned process group; std only signals one child.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
            }
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Profile;
    use crate::test_support::{Project, Provider};
    use anyhow::Result;

    #[test]
    fn current_settings_check_does_not_open_an_approval_bridge() -> Result<()> {
        let project = Project::try_new()?;
        let fixture = project.fixture(Provider::Antigravity)?;
        let mut profile = Profile::try_new(&fixture.executable)?;
        let (account, _) = profile.metadata("config")?;
        let socket = profile.runtime.path().join("g");
        profile.verify_inherited_settings(&account)?;
        assert!(profile.root.join("config/gate.sh").is_file());
        assert!(!socket.try_exists()?);
        Ok(())
    }
}

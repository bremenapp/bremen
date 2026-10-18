use super::protocol;
use crate::{
    provider_io::{JsonLines, RPC_WAIT},
    supervisor::ProcessCommand,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Instant,
};
use tempfile::TempDir;

pub(super) struct Profile {
    _directory: TempDir,
    pub root: PathBuf,
    pub cwd: PathBuf,
    executable: PathBuf,
    sandbox: String,
    pub(super) native: bool,
    pub(super) allow_credits: bool,
}
pub(super) fn quoted(path: &Path) -> Result<String> {
    let value = path.to_str().context("The Gemini path must be UTF-8")?;
    ensure!(
        !value.chars().any(char::is_control),
        "The Gemini path contains control characters"
    );
    Ok(serde_json::to_string(value)?)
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
    git_metadata: Option<&Path>,
) -> Result<String> {
    let write_workspace = if writes {
        let mut allowed = format!("(allow file-write* (subpath {}))", quoted(workspace)?);
        if let Some(path) = git_metadata {
            allowed.push_str(&format!(
                "\n(allow file-write* (subpath {}))",
                quoted(path)?
            ));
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
"#,
        quoted(root)?,
        write_workspace,
        quoted(&root.join("config"))?,
        quoted(&root.join("antigravity-cli/settings.json"))?,
        quoted(root)?,
        quoted(&root.join("antigravity-cli"))?,
        quoted(&root.join("workspace"))?
    ))
}
impl Profile {
    pub fn protect(&mut self, path: &Path) -> Result<()> {
        self.sandbox
            .push_str(&format!("(deny file-write* (subpath {}))\n", quoted(path)?));
        Ok(())
    }
    /// Native discovery uses explicit instruction and skill sources. Other
    /// customizations stay disabled, and only the immutable Sitta gate runs.
    pub fn enable_native(
        &mut self,
        workspace: &Path,
        writes: bool,
        git_metadata: Option<&Path>,
        expected_account: &str,
        child_instructions: &str,
    ) -> Result<super::bridge::Bridge> {
        let workspace = workspace.canonicalize()?;
        let socket = self.root.join("config/g");
        let bridge = super::bridge::Bridge::bind(&socket)?;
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
        fs::write(
            self.root.join("config/hooks.json"),
            serde_json::to_vec(&json!({
                "sitta-gate":{
                    "PreToolUse":[{"matcher":"*","hooks":[handler.clone()]}],
                    "PostToolUse":[{"matcher":"*","hooks":[post_handler]}],
                    "Stop":[handler]
                }
            }))?,
        )?;
        let inherited = super::inheritance::settings(&workspace, &self.root, false)?;
        fs::write(self.root.join("config/agents/sitta.md"), concat!(
            "---\nname: sitta\ndescription: Sitta native development agent.\nmainAgent: true\nsubagent: false\nmodel: inherit\n",
            "tools: [view_file, list_dir, find_by_name, grep_search, read_url_content, write_to_file, replace_file_content, multi_replace_file_content, run_command, manage_task, invoke_subagent, finish]\n",
            "CUSTOMIZATIONScommandExecutionPolicy: auto\n---\n",
            "Sitta coordinates the task, role, permissions, quota and verification. Use native tools in the assigned task workspace, which is specified in the user message. Use absolute paths and the assigned workspace for command Cwd. Read inherited skills and references at their original paths, including outside the workspace; Sitta authorizes each read. ",
            "Every tool is gated by Sitta. When useful, invoke one sitta-reader per tool call for read-only inspection within your current role. Use the inherited model and workspace; omit Model or set it to inherit. Wait for the automatic child result before finishing; do not poll or message other agents. Do not change configuration, request persistent permission, or create persistent/background services. For a long-running command, wait for its result with manage_task before finishing. Read-only roles may run inspection commands; filesystem writes remain blocked. ",
            "Report actual tool results separately from your assessment. Call finish with the requested structured response, an empty actions array and the final response in summary.\n"
        ).replace("CUSTOMIZATIONS", &inherited))?;
        let inherited = super::inheritance::settings(&workspace, &self.root, true)?;
        fs::write(self.root.join("config/agents/sitta-reader.md"), format!(
            "---\nname: sitta-reader\ndescription: Read-only inspection within the parent's current Sitta role.\nmainAgent: false\nsubagent: true\nmodel: inherit\ntools: [view_file, list_dir, find_by_name, grep_search, finish]\n{inherited}commandExecutionPolicy: off\n---\n{child_instructions}\n"
        ))?;
        fs::write(
            self.root.join("antigravity-cli/settings.json"),
            serde_json::to_vec(&json!({
                "useG1Credits":self.allow_credits,"toolPermission":"strict",
                "permissions":{"deny":["mcp(*)","execute_url(*)"]}
            }))?,
        )?;
        self.sandbox = native_sandbox(&self.root, &workspace, writes, git_metadata)?;
        self.sandbox
            .push_str(&super::inheritance::seal(&workspace)?);
        self.cwd = workspace;
        fs::create_dir(self.root.join("tmp"))?;
        self.native = true;
        let (account, mut data) = self
            .metadata("hooks")
            .context("Failed to query Gemini approval hooks")?;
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
        // Hook action ordering is not an execution policy.
        for value in [&mut data, &mut expected] {
            if let Some(actions) = value
                .pointer_mut("/hooks/0/actions")
                .and_then(Value::as_array_mut)
            {
                actions.sort_by_cached_key(Value::to_string);
            }
        }
        ensure!(
            data == expected,
            "Gemini did not apply the approval hook configuration"
        );
        ensure!(
            account == expected_account,
            "The Gemini account changed while querying hooks"
        );
        Ok(bridge)
    }
    #[cfg(test)]
    pub fn new(executable: &Path) -> Result<Self> {
        Self::with_credits(executable, false)
    }
    pub fn with_credits(executable: &Path, allow_credits: bool) -> Result<Self> {
        ensure!(
            executable.is_absolute(),
            "The Gemini executable path must be absolute"
        );
        let executable = executable.canonicalize()?;
        let directory = tempfile::Builder::new().prefix("sitta-gemini-").tempdir()?;
        let root = directory.path().canonicalize()?;
        let cwd = root.join("workspace");
        for path in [
            &cwd,
            &root.join("config/agents"),
            &root.join("config/projects"),
            &root.join("antigravity-cli"),
        ] {
            fs::create_dir_all(path)?;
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
        fs::write(root.join("config/agents/sitta.md"), concat!(
            "---\nname: sitta\ndescription: Sitta file proposal agent.\nmainAgent: true\nsubagent: false\nmodel: inherit\ntools: [finish]\nskills: []\nplugins: []\nmcpServers: []\ncommandExecutionPolicy: off\n---\n",
            "Sitta owns the task, files, permissions and verification. You have only the finish tool. Call finish directly with the structured result; do not return prose first. ",
            "Propose file actions using the supplied sitta_read_file and sitta_write_file specifications. Sitta executes these actions and supplies their results in the next message. ",
            "Read before replacement and use the returned SHA-256. Set expected_sha256 to null for a new file. Do not execute commands, delegate, change settings or claim checks you did not run. ",
            "For a file-action proposal, put a brief user-facing update in the optional progress field, in the user's language. It is displayed verbatim: exclude control JSON, tool arguments and private reasoning. Omit progress when actions is empty; summary carries the requested final response. ",
            "Return an empty actions array with a summary when the requested work is done.\n"))?;
        let sandbox = sandbox(&executable, &root)?;
        Ok(Self {
            _directory: directory,
            root,
            cwd,
            executable,
            sandbox,
            native: false,
            allow_credits,
        })
    }
    pub fn command(&self, args: &[String]) -> ProcessCommand {
        let mut command = ProcessCommand::new("/usr/bin/sandbox-exec");
        command.args = vec![
            "-p".into(),
            self.sandbox.clone().into(),
            self.executable.as_os_str().into(),
            format!("--gemini_dir={}", self.root.display()).into(),
            "--app_data_dir=antigravity-cli".into(),
            "--log-file".into(),
            "/dev/stderr".into(),
        ];
        if self.native && !args.iter().any(|arg| arg == "--agent") {
            command.args.extend(["--agent".into(), "sitta".into()]);
        }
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
        command
            .env
            .insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into());
        if self.native {
            for (key, value) in [
                ("SHELL", "/bin/sh"),
                ("ENV", "/dev/null"),
                ("BASH_ENV", "/dev/null"),
            ] {
                command.env.insert(key.into(), value.into());
            }
            command
                .env
                .insert("TMPDIR".into(), self.root.join("tmp").into_os_string());
            command
                .env
                .insert("ZDOTDIR".into(), self.root.join("config").into_os_string());
        }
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
                "--agent".into(),
                "sitta".into(),
                "--model".into(),
                model.into(),
                "--input-format".into(),
                "stream-json".into(),
                "--output-format".into(),
                "stream-json".into(),
                "--print-timeout".into(),
                "0".into(),
                "--disable-slash-commands".into(),
                "--json-schema".into(),
                serde_json::to_string(&protocol::schema())?,
                "--dangerously-skip-permissions".into(),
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
                && init.pointer("/init/agent").and_then(Value::as_str) == Some("sitta")
                && init
                    .pointer("/init/permission_mode")
                    .and_then(Value::as_str)
                    == Some("always-proceed")
                && init.pointer("/init/cwd").and_then(Value::as_str) == self.cwd.to_str()
                && init.pointer("/init/json_schema") == Some(&protocol::schema())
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
            "The Gemini query response count does not match"
        );
        let value = frames.remove(0);
        ensure!(
            value["status"] == "SUCCESS"
                && value.pointer("/command/name").and_then(Value::as_str) == Some(name)
                && value["num_turns"] == 0,
            "The Gemini metadata query failed"
        );
        Ok((
            account.context("Could not verify the Gemini query account")?,
            value["command"]["data"].clone(),
        ))
    }
    pub fn models(&self) -> Result<(String, Vec<String>)> {
        let (account, frames) = self.read(&["models".into()], true, true)?;
        let mut models = Vec::new();
        for value in frames {
            let line = value.as_str().context("Invalid Gemini model list")?;
            if line.is_empty() || line == "Fetching available models..." {
                continue;
            }
            let (id, _) = line
                .split_once('\t')
                .context("The Gemini model list format changed")?;
            if id.starts_with("gemini-") {
                ensure!(
                    id.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c)),
                    "Invalid Gemini model identity"
                );
                if !models.iter().any(|m| m == id) {
                    models.push(id.into());
                }
            }
        }
        ensure!(!models.is_empty(), "The Gemini model list is missing");
        Ok((
            account.context("Could not verify the Gemini model query account")?,
            models,
        ))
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
        let child = command
            .spawn()
            .context("Could not start the Gemini query")?;
        let mut guard = MetadataProcess(Some(child));
        let child = guard.0.as_mut().unwrap();
        let mut wire = JsonLines::new(
            child.stdin.take().context("Gemini input is unavailable")?,
            child
                .stdout
                .take()
                .context("Gemini output is unavailable")?,
            child
                .stderr
                .take()
                .context("Gemini error output is unavailable")?,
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
                    ensure!(frames.len() < 256, "The Gemini query response is too large");
                    frames.push(v);
                }
                Ok(None) => {}
                Err(_) if wire.output_closed() => break,
                Err(e) => return Err(e),
            }
            ensure!(Instant::now() < deadline, "The Gemini query timed out");
        }
        // EOF of stdout may precede the last diagnostic chunk. Drain both pipes
        // before accepting an account snapshot (the shared transport handles it).
        ensure!(
            !account_required || account.is_some(),
            "The Gemini query account is missing"
        );
        let child = guard.0.as_mut().unwrap();
        loop {
            if let Some(status) = crate::supervisor::peek_exit(child)? {
                ensure!(status.success(), "The Gemini query process failed");
                if crate::supervisor::utility_group_stopped(child)? {
                    child.wait()?;
                    break;
                }
            }
            ensure!(
                Instant::now() < deadline,
                "Timed out waiting for the Gemini query to exit"
            );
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
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
            }
            let _ = child.wait();
        }
    }
}

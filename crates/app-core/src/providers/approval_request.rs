//! What a native approval request asks the user to allow, read once from the
//! provider's params. The approval sheet shows it, and the thread's record of
//! the answer keeps its one-line summary.
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ApprovalRequest {
    pub kind: ApprovalRequestKind,
    /// What is asked, one item per line. A command is a single line.
    pub lines: Vec<AskedLine>,
    /// The folder a command runs in, when the provider names it.
    pub cwd: Option<String>,
    /// Why the provider asks, in its own words.
    pub reason: Option<String>,
    /// The tool's whole input, when no line names what the tool acts on.
    pub input: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRequestKind {
    Command,
    File,
    Access,
    Tool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AskedLine {
    /// The kind of access or the tool, such as `write` or `WebFetch`; empty
    /// for a command or when the line names only what is asked.
    pub kind: String,
    /// What the access or tool applies to; empty for network access or a tool
    /// that names no target.
    pub target: String,
}

impl AskedLine {
    fn new(kind: &str, target: &str) -> Self {
        Self {
            kind: kind.into(),
            target: target.into(),
        }
    }
}

// Claude tool input keys that name what the tool acts on, in order of
// preference. The first two are files the tool changes.
const CLAUDE_FILE_KEYS: [&str; 2] = ["file_path", "notebook_path"];
const CLAUDE_TARGET_KEYS: [&str; 4] = ["path", "url", "pattern", "query"];

impl ApprovalRequest {
    /// What a Codex approval asks for; None for a question or form.
    pub(crate) fn codex(method: &str, params: &Value) -> Option<Self> {
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        let (kind, lines, input) = match method {
            "item/tool/requestUserInput" | "mcpServer/elicitation/request" => return None,
            "item/commandExecution/requestApproval" => (
                ApprovalRequestKind::Command,
                vec![AskedLine::new("", text("command").unwrap_or("a command"))],
                None,
            ),
            "item/fileChange/requestApproval" => (
                ApprovalRequestKind::File,
                vec![text("grantRoot").map_or_else(
                    || AskedLine::new("", "file changes"),
                    |root| AskedLine::new("write", root),
                )],
                None,
            ),
            "item/permissions/requestApproval" => {
                let permissions = &params["permissions"];
                let files = permissions
                    .get("fileSystem")
                    .or_else(|| permissions.get("file_system"));
                let mut lines: Vec<AskedLine> = ["write", "read"]
                    .into_iter()
                    .flat_map(|kind| {
                        files
                            .and_then(|f| f[kind].as_array())
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(move |path| AskedLine::new(kind, path))
                    })
                    .collect();
                if !permissions["network"].is_null() {
                    lines.push(AskedLine::new("network", ""));
                }
                if lines.is_empty() {
                    lines.push(AskedLine::new("", "access"));
                }
                (ApprovalRequestKind::Access, lines, None)
            }
            // A request this app does not know: its method and everything it sent.
            method => (
                ApprovalRequestKind::Tool,
                vec![AskedLine::new("", method)],
                Some(pretty(params)),
            ),
        };
        Some(Self {
            kind,
            lines,
            cwd: text("cwd")
                .filter(|_| kind == ApprovalRequestKind::Command)
                .map(Into::into),
            reason: text("reason").map(Into::into),
            input,
        })
    }

    /// What a Claude tool approval asks for: a command, or the tool and what
    /// it acts on. None for `AskUserQuestion`, which is a question.
    pub(crate) fn claude(params: &Value) -> Option<Self> {
        let tool = params["tool_name"].as_str().unwrap_or("a tool");
        if tool == "AskUserQuestion" {
            return None;
        }
        let input = &params["input"];
        let text = |key: &str| input[key].as_str();
        let (kind, line) = if let Some(command) = text("command") {
            (ApprovalRequestKind::Command, AskedLine::new("", command))
        } else if let Some(file) = CLAUDE_FILE_KEYS.into_iter().find_map(text) {
            (ApprovalRequestKind::File, AskedLine::new(tool, file))
        } else {
            let target = CLAUDE_TARGET_KEYS.into_iter().find_map(text);
            (
                ApprovalRequestKind::Tool,
                AskedLine::new(tool, target.unwrap_or_default()),
            )
        };
        let shown = kind == ApprovalRequestKind::Tool
            && line.target.is_empty()
            && input.as_object().is_some_and(|fields| !fields.is_empty());
        // Claude runs sandboxed Bash without asking, so a Bash approval with
        // the sandbox off is a retry outside it.
        let outside = input["dangerouslyDisableSandbox"] == true;
        let reason = [
            outside.then_some("Runs outside Claude Code's sandbox."),
            text("description").filter(|d| !d.is_empty()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        Some(Self {
            kind,
            lines: vec![line],
            cwd: None,
            reason: (!reason.is_empty()).then_some(reason),
            input: shown.then(|| pretty(input)),
        })
    }

    /// The request on one line, such as "cargo test", "Write /a.rs" or
    /// "write /out, read /in, network".
    pub(crate) fn summary(&self) -> String {
        self.lines
            .iter()
            .map(
                |line| match (line.kind.is_empty(), line.target.is_empty()) {
                    (true, _) => line.target.clone(),
                    (false, true) => line.kind.clone(),
                    (false, false) => format!("{} {}", line.kind, line.target),
                },
            )
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn line(kind: &str, target: &str) -> AskedLine {
        AskedLine::new(kind, target)
    }

    #[test]
    fn codex_requests_name_the_command_files_or_access() {
        let command = ApprovalRequest::codex(
            "item/commandExecution/requestApproval",
            &json!({"command":"cargo test","cwd":"/work","reason":"Run the tests"}),
        )
        .expect("a command is an approval");
        assert_eq!(command.kind, ApprovalRequestKind::Command);
        assert_eq!(command.lines, [line("", "cargo test")]);
        assert_eq!(command.cwd.as_deref(), Some("/work"));
        assert_eq!(command.reason.as_deref(), Some("Run the tests"));
        assert_eq!(command.summary(), "cargo test");

        let files = |params| ApprovalRequest::codex("item/fileChange/requestApproval", &params);
        let root = files(json!({"grantRoot":"/work","cwd":"/work"}))
            .expect("a file change is an approval");
        assert_eq!(root.kind, ApprovalRequestKind::File);
        assert_eq!(root.summary(), "write /work");
        assert_eq!(root.cwd, None, "only a command runs in a folder");
        let bare = files(json!({})).expect("a file change is an approval");
        assert_eq!(bare.summary(), "file changes");

        let access = |params| ApprovalRequest::codex("item/permissions/requestApproval", &params);
        let open = access(json!({"permissions":{"fileSystem":{"write":["/out"],"read":["/in"]},"network":{"enabled":true}}}))
            .expect("a permission request is an approval");
        assert_eq!(open.kind, ApprovalRequestKind::Access);
        assert_eq!(
            open.lines,
            [
                line("write", "/out"),
                line("read", "/in"),
                line("network", "")
            ]
        );
        assert_eq!(open.summary(), "write /out, read /in, network");
        let snake = access(json!({"permissions":{"file_system":{"read":["/in"]}}}))
            .expect("a permission request is an approval");
        assert_eq!(snake.summary(), "read /in");
        let empty = access(json!({})).expect("a permission request is an approval");
        assert_eq!(empty.summary(), "access");

        let unknown = ApprovalRequest::codex("item/other/requestApproval", &json!({"a":1}))
            .expect("an unknown request still asks for approval");
        assert_eq!(unknown.kind, ApprovalRequestKind::Tool);
        assert_eq!(unknown.summary(), "item/other/requestApproval");
        assert_eq!(unknown.input.as_deref(), Some("{\n  \"a\": 1\n}"));

        for question in [
            "item/tool/requestUserInput",
            "mcpServer/elicitation/request",
        ] {
            assert_eq!(ApprovalRequest::codex(question, &json!({})), None);
        }
    }

    #[test]
    fn claude_requests_name_the_command_or_the_tool_and_its_target() {
        let request = |tool: &str, input| {
            ApprovalRequest::claude(&json!({"tool_name":tool,"input":input}))
                .expect("a tool approval")
        };
        let bash = request(
            "Bash",
            json!({"command":"git push","description":"Push the branch"}),
        );
        assert_eq!(bash.kind, ApprovalRequestKind::Command);
        assert_eq!(bash.summary(), "git push");
        assert_eq!(bash.reason.as_deref(), Some("Push the branch"));
        let outside = request(
            "Bash",
            json!({"command":"git push","description":"Push the branch","dangerouslyDisableSandbox":true}),
        );
        assert_eq!(
            outside.reason.as_deref(),
            Some("Runs outside Claude Code's sandbox. Push the branch")
        );

        let write = request("Write", json!({"file_path":"/a.rs","content":"x"}));
        assert_eq!(write.kind, ApprovalRequestKind::File);
        assert_eq!(write.lines, [line("Write", "/a.rs")]);
        assert_eq!(write.summary(), "Write /a.rs");
        assert_eq!(write.input, None);
        let notebook = request("NotebookEdit", json!({"notebook_path":"/n.ipynb"}));
        assert_eq!(notebook.kind, ApprovalRequestKind::File);

        let fetch = request(
            "WebFetch",
            json!({"url":"https://example.com","prompt":"read"}),
        );
        assert_eq!(fetch.kind, ApprovalRequestKind::Tool);
        assert_eq!(fetch.summary(), "WebFetch https://example.com");
        assert_eq!(fetch.input, None);
        assert_eq!(
            request("Grep", json!({"pattern":"fn main"})).summary(),
            "Grep fn main"
        );

        let search = request("WebSearch", json!({}));
        assert_eq!(search.summary(), "WebSearch");
        assert_eq!(search.input, None);
        let tool = request("mcp__docs__read", json!({"id":7}));
        assert_eq!(tool.summary(), "mcp__docs__read");
        assert_eq!(tool.input.as_deref(), Some("{\n  \"id\": 7\n}"));

        assert_eq!(
            ApprovalRequest::claude(&json!({"tool_name":"AskUserQuestion","input":{}})),
            None
        );
    }
}

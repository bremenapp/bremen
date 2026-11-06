//! Text-only Codex contracts; keep all such decisions at this provider boundary.
//!
//! The pinned `JSONRPCErrorError` schema has an untyped `data` field. These
//! errors use `invalid_request` (-32600, no data), shared with unrelated errors:
//! <https://github.com/openai/codex/blob/rust-v0.164.0/codex-rs/app-server/src/error_code.rs>
//! thread/read status and turn/completed do not identify a failed resume/delete
//! or an interrupt response. No additional RPC is used to infer their outcome.
use crate::providers::compatibility::version_atom;
use serde_json::Value;

pub(crate) struct CliText;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RpcError {
    MissingThread,
    ArchivedThread,
    NoActiveTurn,
}

impl CliText {
    pub fn version(output: &str) -> Option<&str> {
        version_atom(output.trim().strip_prefix("codex-cli ")?)
    }

    // --help has no machine-readable capability mode. Check declarations,
    // rather than mentions of an option in descriptions or diagnostic prose.
    pub fn supports_login(help: &str) -> bool {
        help.lines()
            .any(|line| line.trim_start().starts_with("login "))
            && help
                .lines()
                .any(|line| line.trim_start().starts_with("-c, --config <"))
    }

    pub(super) fn rpc_error(method: &str, error: &Value) -> Option<RpcError> {
        if error.get("code").and_then(Value::as_i64) != Some(-32600)
            || error.get("data").is_some_and(|data| !data.is_null())
        {
            return None;
        }
        let message = error.get("message")?.as_str()?;
        match method {
            "thread/delete" if nonempty_suffix(message, "no rollout found for thread id ") => {
                Some(RpcError::MissingThread)
            }
            "thread/read" if nonempty_suffix(message, "thread not loaded: ") => {
                Some(RpcError::MissingThread)
            }
            "thread/resume" if archived(message) => Some(RpcError::ArchivedThread),
            "turn/interrupt" if message == "no active turn to interrupt" => {
                Some(RpcError::NoActiveTurn)
            }
            _ => None,
        }
    }
}

fn nonempty_suffix(message: &str, prefix: &str) -> bool {
    message
        .strip_prefix(prefix)
        .is_some_and(|id| !id.is_empty() && !id.chars().any(char::is_whitespace))
}

fn archived(message: &str) -> bool {
    let Some((id, command)) = message
        .strip_prefix("session ")
        .and_then(|message| message.split_once(" is archived. Run `codex unarchive "))
    else {
        return false;
    };
    !id.is_empty()
        && !id.chars().any(char::is_whitespace)
        && command.strip_suffix("` to unarchive it first.") == Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::wire;
    use serde_json::json;

    fn capture() -> Value {
        serde_json::from_str(include_str!("../../tests/cli_contracts/output.json")).unwrap()
    }

    #[test]
    fn pinned_offline_output_contract() {
        let capture = capture();
        let sources: Value =
            serde_json::from_str(include_str!("../../tests/cli_contracts/sources.json")).unwrap();
        // Updating the tested releases requires reviewing a new real capture.
        assert_eq!(
            json!(super::super::CLI_VERSIONS),
            sources["codex"]["tested_versions"]
        );
        let captured_version = sources["codex"]["captured_version"].as_str().unwrap();
        assert!(super::super::CLI_VERSIONS.contains(&captured_version));
        assert_eq!(
            CliText::version(capture["codex"]["version"].as_str().unwrap()),
            Some(captured_version)
        );
        let schema: Value = serde_json::from_str(include_str!(
            "../../tests/cli_contracts/JSONRPCErrorError.json"
        ))
        .unwrap();
        assert_eq!(schema["required"], json!(["code", "message"]));
        assert_eq!(schema["properties"]["data"], true);
        assert!(CliText::supports_login(
            capture["codex"]["help"].as_str().unwrap()
        ));
        let errors = capture["codex"]["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 4);
        for (entry, expected) in errors.iter().zip([
            RpcError::MissingThread,
            RpcError::MissingThread,
            RpcError::ArchivedThread,
            RpcError::NoActiveTurn,
        ]) {
            let method = entry["method"].as_str().unwrap();
            assert_eq!(CliText::rpc_error(method, &entry["error"]), Some(expected));
            let response = json!({"id":1, "error":entry["error"]});
            let error = wire::response(response, method).unwrap_err();
            assert_eq!(
                error.is::<wire::MissingThread>(),
                expected == RpcError::MissingThread
            );
            assert_eq!(
                error.is::<wire::ArchivedThread>(),
                expected == RpcError::ArchivedThread
            );
        }
    }

    #[test]
    fn unknown_errors_never_trigger_recovery_or_interrupt_success() {
        let capture = capture();
        for entry in capture["codex"]["errors"].as_array().unwrap() {
            let method = entry["method"].as_str().unwrap();
            for (field, changed) in [
                ("code", json!(-32603)),
                ("code", Value::Null),
                ("message", json!("an unfamiliar CLI failure")),
                ("data", json!({"reason":"serverShuttingDown"})),
            ] {
                let mut error = entry["error"].clone();
                error[field] = changed;
                assert_eq!(CliText::rpc_error(method, &error), None);
                let failure = wire::response(json!({"error":error}), method).unwrap_err();
                assert!(!failure.is::<wire::MissingThread>());
                assert!(!failure.is::<wire::ArchivedThread>());
            }
            assert_eq!(
                CliText::rpc_error("unrelated/method", &entry["error"]),
                None
            );
        }
        for message in [
            "a file is archived",
            "session x is archived. Run `codex unarchive y` to unarchive it first.",
            "session  is archived. Run `codex unarchive ` to unarchive it first.",
        ] {
            assert_eq!(
                CliText::rpc_error("thread/resume", &json!({"code":-32600,"message":message})),
                None
            );
        }
    }

    #[test]
    fn unfamiliar_version_and_help_formats_are_not_evidence() {
        for text in [
            "0.159.2",
            "warning 1.2.3 codex-cli 0.159.2",
            "codex-cli 0.159.2\nother 1.2.3",
            "codex-cli x.y.z",
        ] {
            assert_eq!(CliText::version(text), None);
        }
        for help in [
            "login --config",
            "The login command and --config option were removed",
            "  login-extra\n  -c, --config <value>",
            "  login  Manage login\n  --configuration <value>",
        ] {
            assert!(!CliText::supports_login(help));
        }
    }
}

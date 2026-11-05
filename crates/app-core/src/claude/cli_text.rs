//! Claude's help/version commands have no machine-readable equivalent.
//! --output-format applies to print-mode model output, not these commands:
//! <https://code.claude.com/docs/en/cli-reference>
use crate::providers::compatibility::version_atom;

pub(crate) struct CliText;

impl CliText {
    pub fn version(output: &str) -> Option<&str> {
        version_atom(output.trim().strip_suffix(" (Claude Code)")?)
    }

    pub fn supports_login(help: &str) -> bool {
        help.lines()
            .any(|line| line.trim_start().starts_with("--claudeai "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn pinned_offline_output_contract() {
        let capture: Value =
            serde_json::from_str(include_str!("../../tests/cli_contracts/output.json")).unwrap();
        let sources: Value =
            serde_json::from_str(include_str!("../../tests/cli_contracts/sources.json")).unwrap();
        assert_eq!(
            serde_json::json!([super::super::CLI_VERSION]),
            sources["claude"]["tested_versions"]
        );
        assert_eq!(
            super::super::CLI_VERSION,
            sources["claude"]["captured_version"]
        );
        assert_eq!(
            CliText::version(capture["claude"]["version"].as_str().unwrap()),
            Some(super::super::CLI_VERSION)
        );
        assert!(CliText::supports_login(
            capture["claude"]["help"].as_str().unwrap()
        ));
    }

    #[test]
    fn unfamiliar_version_and_help_formats_are_not_evidence() {
        for text in [
            "2.1.286",
            "warning 1.2.3\n2.1.286 (Claude Code)",
            "2.1.286 (another CLI)",
            "x.y.z (Claude Code)",
        ] {
            assert_eq!(CliText::version(text), None);
        }
        for help in [
            "Use --claudeai to login",
            "  --claudeai-other  Something else",
            "  --console  Use API billing",
        ] {
            assert!(!CliText::supports_login(help));
        }
    }
}

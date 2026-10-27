use super::{
    bridge, ensure, json, transcript, AgentTool, AgentToolRun, AgentToolStatus, AntigravityAttempt,
    AntigravityEvent, Assignment, Context, Result, Store, Usage, Value,
};
use std::collections::BTreeMap;
mod subagents;
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_truncation_is_only_a_prefix_witness_for_full_hook_input() {
        let prefix = "한".repeat(512);
        assert!(super::native_state::parameter_matches(
            &json!(format!("{prefix}…")),
            &json!(format!("{prefix}full tail"))
        ));
        assert!(!super::native_state::parameter_matches(
            &json!(format!("{prefix}…")),
            &json!(format!("changed {prefix}"))
        ));
        assert!(!super::native_state::parameter_matches(
            &json!("short…"),
            &json!("shorter")
        ));
        assert!(!super::native_state::parameter_matches(
            &json!(format!("{prefix}…")),
            &json!(prefix)
        ));
        assert!(super::native_state::parameter_matches(
            &json!("literal…"),
            &json!("literal…")
        ));
    }
}
mod native_state;
pub use native_state::AntigravityApproval;
pub(super) use native_state::NativeState;

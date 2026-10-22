//! The decision transport holds a proposal until the provider finishes its turn.
//! Recording arguments never accepts a plan or changes the workflow.
pub(crate) mod http;
use crate::orchestration::{DecisionData, RoleRequest};
use anyhow::{ensure, Result};
use serde_json::{json, Value};

pub(crate) const NAME: &str = "sitta_decide";
pub(crate) const SERVER: &str = "sitta_decisions";
pub(crate) const CAPABILITY: &str = "Sitta decision tool";
pub(crate) const LIMIT: usize = 64 * 1024;
// Initial call plus two argument corrections in the same provider turn.
const MAX_ARGUMENT_ERRORS: u8 = 3;
pub(crate) const RETRY_EXHAUSTED: &str =
    "sitta_decide arguments remained invalid after two retries";

#[derive(Debug)]
struct ArgumentError {
    reason: String,
    first: bool,
    exhausted: bool,
}
impl std::fmt::Display for ArgumentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}
impl std::error::Error for ArgumentError {}

#[derive(Default)]
pub(crate) struct Inbox {
    arguments: Option<Value>,
    argument_errors: u8,
}
impl Inbox {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn arguments(&self) -> Option<Value> {
        self.arguments.clone()
    }
    pub fn submit(&mut self, arguments: &Value) -> Result<()> {
        ensure!(
            self.arguments.is_none(),
            "A decision was already submitted for this turn"
        );
        ensure!(!self.exhausted(), "{RETRY_EXHAUSTED}");
        if let Err(error) = Self::validate(arguments) {
            self.argument_errors += 1;
            return Err(ArgumentError {
                reason: error.to_string().chars().take(512).collect(),
                first: self.argument_errors == 1,
                exhausted: self.exhausted(),
            }
            .into());
        }
        self.arguments = Some(arguments.clone());
        Ok(())
    }
    pub fn exhausted(&self) -> bool {
        self.argument_errors >= MAX_ARGUMENT_ERRORS
    }
    fn validate(arguments: &Value) -> Result<()> {
        ensure!(
            serde_json::to_vec(arguments)?.len() <= LIMIT,
            "Decision arguments exceed the transport limit"
        );
        // Content and allocation checks belong to orchestration after the turn.
        // A malformed call can be corrected using the tool result in this turn.
        let decision: DecisionData<RoleRequest> = serde_json::from_value(arguments.clone())?;
        if let Some(response) = &decision.response {
            ensure!(
                !response.trim().is_empty() && response.len() <= 32 * 1024,
                "The user response is empty or too large"
            );
        }
        match &decision.action {
            crate::orchestration::ActionData::Check { commands, .. } => {
                ensure!(!commands.is_empty(), "A check action requires commands")
            }
            crate::orchestration::ActionData::Ask { question, .. } => {
                ensure!(!question.trim().is_empty(), "The question is empty")
            }
            _ => {}
        }
        Ok(())
    }
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
fn array(items: Value) -> Value {
    json!({"type":"array","items":items})
}
fn nullable(value: Value) -> Value {
    json!({"anyOf":[value,{"type":"null"}]})
}

pub(crate) fn spec() -> Value {
    let string = json!({"type":"string"});
    let strings = array(string.clone());
    let assessment = object(
        json!({"summary":string,"evidence":string,"limitations":strings}),
        &["summary", "evidence", "limitations"],
    );
    let request = object(
        json!({"role":string,"function":nullable(string.clone()),"purpose":{"type":"string","enum":["work","read_only","review","follow_up"]},"instructions":string,"reason":string,"note_refs":array(json!({"type":"integer"}))}),
        &["role", "purpose", "instructions", "reason"],
    );
    let command = object(
        json!({"program":string,"args":strings,"directory":string}),
        &["program", "args", "directory"],
    );
    let option = object(
        json!({"label":string,"description":string,"recommended":{"type":"boolean"}}),
        &["label", "description"],
    );
    let action = json!({"oneOf":[
        object(json!({"kind":{"const":"model"},"request":request}), &["kind","request"]),
        object(json!({"kind":{"const":"check"},"commands":array(command),"on_failure":request,"on_success":nullable(request.clone())}), &["kind","commands","on_failure"]),
        object(json!({"kind":{"const":"complete"},"assessment":assessment}), &["kind","assessment"]),
        object(json!({"kind":{"const":"ask"},"question":string,"options":array(option)}), &["kind","question"]),
        object(json!({"kind":{"const":"reply"}}), &["kind"])
    ]});
    let responsibility = object(
        json!({"role":string,"scope":string,"acceptance":string,"requires_review":{"type":"boolean"}}),
        &["role", "scope", "acceptance"],
    );
    let omitted = object(json!({"role":string,"reason":string}), &["role", "reason"]);
    let plan = object(
        json!({"responsibilities":array(responsibility),"omitted":array(omitted),"reason":string}),
        &["responsibilities", "omitted", "reason"],
    );
    let note = json!({"oneOf":[
        object(json!({"kind":{"const":"fact"},"text":string,"references":strings}), &["kind","text","references"]),
        object(json!({"kind":{"const":"question"},"text":string,"target":string}), &["kind","text","target"]),
        object(json!({"kind":{"const":"concern"},"text":string}), &["kind","text"])
    ]});
    let schema = object(
        json!({
            "response":nullable(string.clone()),
            "title":nullable(string.clone()),
            "progress":object(json!({"completed":strings,"remaining":strings,"constraints":strings}), &["completed","remaining","constraints"]),
            "plan":nullable(plan),"contribution":nullable(assessment),"action":action,
            "notes":array(note),"next_instruction":nullable(string.clone()),"pull_request":nullable(string)
        }),
        &["progress", "action"],
    );
    json!({"name":NAME,"description":"Submit this role's final decision once after finishing its work. Arguments are a proposal; Sitta validates responsibilities and evidence after the turn ends. Ordinary response text is display-only.","inputSchema":schema})
}

/// This tool is needed on every role turn. Supply its schema before Claude's
/// first inference instead of requiring ToolSearch or guessed arguments.
/// Other MCP tools retain the user's loading policy.
pub(crate) fn claude_spec() -> Value {
    let mut tool = spec();
    tool["_meta"] = json!({"anthropic/alwaysLoad":true});
    tool
}

pub(crate) fn result(result: Result<()>) -> Value {
    match result {
        Ok(()) => {
            json!({"content":[{"type":"text","text":"Decision recorded. End this turn; Sitta will validate the proposal before acting."}]})
        }
        Err(error) => {
            let mut text = format!("Decision not recorded: {error}.");
            if let Some(error) = error.downcast_ref::<ArgumentError>() {
                if error.first {
                    text.push_str(&format!(" Correct the arguments and call sitta_decide again; at most two retries are allowed. Input schema: {}", spec()["inputSchema"]));
                } else if error.exhausted {
                    text.push_str(
                        " End this turn. Sitta will use response repair after confirming cleanup.",
                    );
                } else {
                    text.push_str(" Correct the arguments; one retry remains.");
                }
            }
            json!({"isError":true,"content":[{"type":"text","text":text}]})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn proposal() -> Value {
        json!({"response":"Ready", "progress":{"completed":[],"remaining":[],"constraints":[]},"action":{"kind":"ask","question":"Choose the missing requirement"}})
    }
    #[test]
    fn invalid_arguments_can_be_corrected_but_a_recorded_decision_cannot_be_replaced() {
        let mut inbox = Inbox::default();
        let mut invalid = proposal();
        invalid["action"]["question"] = json!(" ");
        assert!(inbox.submit(&invalid).is_err());
        assert!(inbox.arguments().is_none());
        inbox.submit(&proposal()).unwrap();
        let mut replacement = proposal();
        replacement["response"] = json!("Different answer");
        assert!(inbox.submit(&replacement).is_err());
        assert_eq!(inbox.arguments(), Some(proposal()));
        inbox.clear();
        assert!(inbox.arguments().is_none());
        inbox.submit(&replacement).unwrap();
    }
    #[test]
    fn two_retries_allow_correction_but_exhaustion_latches_until_the_next_turn() {
        let mut inbox = Inbox::default();
        let bad = json!({});
        for index in 0..2 {
            let reply = result(inbox.submit(&bad));
            assert_eq!(
                reply["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("Input schema:"),
                index == 0
            );
            assert!(!inbox.exhausted());
        }
        inbox.submit(&proposal()).unwrap();
        inbox.clear();
        for _ in 0..3 {
            assert!(inbox.submit(&bad).is_err());
        }
        assert!(inbox.exhausted());
        assert!(inbox.submit(&proposal()).is_err());
        assert!(inbox.arguments().is_none());
        inbox.clear();
        assert!(!inbox.exhausted());
        inbox.submit(&proposal()).unwrap();
    }
    #[test]
    fn execution_settings_are_not_decision_arguments() {
        let mut value = proposal();
        value["action"] = json!({"kind":"model","request":{"role":"implementation","purpose":"work","instructions":"Inspect","reason":"Needed","model":"unconfigured"}});
        assert!(Inbox::default().submit(&value).is_err());
    }
}

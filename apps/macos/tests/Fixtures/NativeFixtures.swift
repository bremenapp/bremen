import Foundation

@testable import Sitta

func fixtureJSON(_ text: String) -> JSON {
  try! JSONDecoder().decode(JSON.self, from: Data(text.utf8))
}
func fixtureDecode<Value: Decodable>(_ type: Value.Type, _ value: JSON) -> Value {
  try! JSONDecoder().decode(type, from: JSONEncoder().encode(value))
}
func fixtureStorage() -> JSON {
  fixtureJSON(#"{"bytes":null,"measured_ms":null,"error":null}"#)
}
func fixtureShutdownStatus(running: Int64 = 0, creating: Bool = false, connecting: Bool = false) -> JSON {
  .object([
    "running_tasks": .integer(running), "creating_task": .bool(creating),
    "connecting": .bool(connecting),
  ])
}
func fixtureHome(tasks: [JSON] = []) -> JSON {
  .object([
    "notification_tasks": .array(tasks),
    "notifications": fixtureJSON(#"{"response_needed":"sound","completed":"silent","failed":"silent"}"#),
    "tasks": .array(tasks), "response_needed": .integer(0), "usage": .array([]),
    "teams": .array([
      fixtureJSON(#"{"reference":{"id":1,"revision":1},"config":{"name":"Fixture"}}"#)
    ]),
    "default_team": fixtureJSON(#"{"id":1,"revision":1}"#),
    "connections": fixtureJSON(#"""
      [{"provider":"codex","usage_provider":"openai","display_name":"Codex","brand_key":"openai","model_menu_order":1,"multiple_accounts":true,"credits_tooltip":"Allows speeds that use credits outside your plan","executable":null,"inheritance":[]},
       {"provider":"claude","usage_provider":"anthropic","display_name":"Claude","brand_key":"anthropic","model_menu_order":0,"multiple_accounts":true,"credits_tooltip":"Fast uses usage credits outside your plan. Your Anthropic account sets the budget; costs shown are estimates","executable":null,"inheritance":[]},
       {"provider":"antigravity","usage_provider":"google","display_name":"Antigravity","brand_key":"google","model_menu_order":2,"multiple_accounts":false,"credits_tooltip":"Allows your personal AI credits","executable":null,"inheritance":[]}]
      """#),
    "clients": .array([]), "catalog": .array([]), "projects": .array([]),
    "project_preferences": .object([:]), "chats": .array([]), "next_before": .null,
    "policy": fixtureJSON(#"{"revision":"fixture","models":[],"windows":[]}"#),
    "storage": fixtureStorage(),
  ])
}
func fixtureControl(_ session: String) -> JSON {
  .object([
    "session": .string(session), "revision": .integer(7), "workflow_revision": .integer(3),
    "running": .bool(false), "cancelling": .bool(false), "recovering": .bool(false),
    "recovery": .null, "recovery_detail": .null, "pending": .null, "status": .null,
    "can_run": .bool(true), "can_cancel": .bool(false), "question": .null,
    "native_plan": .null, "limit_question": .null, "waiting_until": .null,
    "pending_messages": .integer(0), "question_options": .array([]), "next_instruction": .null,
  ])
}
func fixtureEntry(_ seq: Int, text: String = "saved") -> JSON {
  .object([
    "seq": .integer(Int64(seq)), "at_ms": .integer(1), "source": .null,
    "kind": .string("task"), "text": .string(text), "detail": .string(""),
    "reference": .null, "truncated": .bool(false),
  ])
}
func fixturePage(
  _ entries: [JSON] = [], seq: Int64 = 0, hasMore: Bool = false,
  omitted: Int64? = nil, capturing: Bool = false, state: String = "Ready"
) -> JSON {
  .object([
    "cursor": .object(["journal": .string("journal"), "task_id": .integer(1), "seq": .integer(seq)]
    ),
    "chapters": .array([]), "checks": .array([]), "messages": .array([]),
    "entries": .array(entries), "has_more": .bool(hasMore),
    "omitted_through": omitted.map(JSON.integer) ?? .null,
    "prior_history_unavailable": .bool(false), "capture_unfinished": .bool(capturing),
    "task": .object([
      "id": .integer(1), "request": .string("Fixture"),
      "request_truncated": .bool(false), "state": .string(state),
    ]),
  ])
}
func view(_ session: String, report: JSON = fixtureJSON(#"{"attempts":[],"tokens":[]}"#)) -> JSON {
  .object([
    "workspace": fixtureJSON(#"{"mode":"current","project":"/tmp","path":"/tmp","branch":null,"base_branch":null,"baseline_commit":null}"#),
    "control": fixtureControl(session), "timeline": fixturePage(), "storage": fixtureStorage(),
    "report": report,
  ])
}

func fixtureUsage(_ input: Int64) -> JSON {
  fixtureJSON("""
    {"attempts":[{"submitted_turns":null,"attempt":{"id":1,"assignment":{"role":"implementation","model":{"provider":"fixture","account":"a","product":"subscription","model":"m"},"billing":"Subscription","selection":null},"ended_ms":null,"outcome":null,"stop":null},"usage":[{"meter":"m","model":"m","input_tokens":\(input),"output_tokens":null,"cached_input_tokens":null,"cache_creation_input_tokens":null,"reasoning_output_tokens":null,"cost":null,"is_final":false}]}],"tokens":[{"provider":"fixture","tokens":{"input_tokens":\(input),"output_tokens":null,"incomplete":true}}]}
    """)
}

// Recorded task 4: 586 journal entries (542,103 bytes before redaction), eight
// attempts and six receipts. Text, commands, paths and stream IDs are scrubbed;
// event ordering, stream operations, tool payloads and attempt relationships remain.
func recordedTask4() -> TimelinePage {
  let url = Bundle.module.url(forResource: "RecordedTask4", withExtension: "json")!
  return try! JSONDecoder().decode(TimelinePage.self, from: Data(contentsOf: url))
}

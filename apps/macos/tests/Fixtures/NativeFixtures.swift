import Foundation

@testable import DesktopUI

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
    "recovery": .null, "recovery_detail": .null, "workspace_conflict": .null, "pending": .null, "status": .null,
    "can_ask_role": .bool(false), "can_run": .bool(true), "can_cancel": .bool(false), "question": .null,
    "native_plan": .null, "limit_question": .null, "waiting_until": .null,
    "pending_messages": .integer(0), "question_options": .array([]), "next_instruction": .null,
  ])
}
func fixtureThreadItem(_ ordinal: Int, text: String = "saved", revision: Int64? = nil) -> JSON {
  .object([
    "id": .string("event-\(ordinal)"), "ordinal": .integer(Int64(ordinal)),
    "revision": .integer(revision ?? Int64(ordinal)),
    "value": .object(["notice": .object(["id": .string("event-\(ordinal)"), "text": .string(text)])]),
    "summary_text": .null,
    "render": fixtureJSON(#"{"activity":[],"work":{},"files":[],"streaming":false,"question_from":null}"#),
  ])
}
func fixtureThread(_ items: [JSON] = [], seq: Int64 = 0, hasEarlier: Bool = false, total: Int? = nil) -> JSON {
  .object([
    "items": .array(items), "deleted": .array([]),
    "head_revision": .integer(seq), "has_earlier": .bool(hasEarlier),
    "total": .integer(Int64(total ?? (items.count + (hasEarlier ? 1 : 0)))),
    "queued": .array([]), "changes_revision": .integer(0),
  ])
}
func view(_ session: String, report: JSON = fixtureJSON(#"{"attempts":[],"tokens":[]}"#)) -> JSON {
  .object([
    "workspace": fixtureJSON(#"{"mode":"current","project":"/tmp","path":"/tmp","branch":null,"base_branch":null,"baseline_commit":null}"#),
    "control": fixtureControl(session), "thread": fixtureThread(), "storage": fixtureStorage(),
    "report": report,
  ])
}

func fixtureUsage(_ input: Int64) -> JSON {
  fixtureJSON("""
    {"attempts":[{"submitted_turns":null,"attempt":{"id":1,"assignment":{"role":"implementation","model":{"provider":"fixture","account":"a","product":"subscription","model":"m"},"billing":"Subscription","selection":null},"ended_ms":null,"outcome":null,"stop":null},"usage":[{"meter":"m","model":"m","input_tokens":\(input),"output_tokens":null,"cached_input_tokens":null,"cache_creation_input_tokens":null,"reasoning_output_tokens":null,"cost":null,"is_final":false}]}],"tokens":[{"provider":"fixture","tokens":{"input_tokens":\(input),"output_tokens":null,"incomplete":true}}]}
    """)
}

import Foundation

func fixtureJSON(_ text: String) -> JSON {
  try! JSONDecoder().decode(JSON.self, from: Data(text.utf8))
}
func fixtureDecode<Value: Decodable>(_ type: Value.Type, _ value: JSON) -> Value {
  try! JSONDecoder().decode(type, from: JSONEncoder().encode(value))
}
func fixtureStorage() -> JSON {
  fixtureJSON(#"{"bytes":null,"measured_ms":null,"error":null}"#)
}
func fixtureHome(tasks: [JSON] = []) -> JSON {
  .object([
    "tasks": .array(tasks), "response_needed": .integer(0), "usage": .array([]),
    "teams": .array([
      fixtureJSON(#"{"reference":{"id":1,"revision":1},"config":{"name":"Fixture"}}"#)
    ]),
    "default_team": fixtureJSON(#"{"id":1,"revision":1}"#),
    "clients": .array([]), "catalog": .array([]), "projects": .array([]),
    "project_modes": .object([:]),
    "policy": fixtureJSON(#"{"revision":"fixture","models":[]}"#),
    "storage": fixtureStorage(),
  ])
}
func fixtureControl(_ session: String) -> JSON {
  .object([
    "session": .string(session), "revision": .integer(7), "workflow_revision": .integer(3),
    "running": .bool(false), "cancelling": .bool(false), "recovering": .bool(false),
    "recovery": .null, "pending": .null, "status": .null,
    "can_run": .bool(true), "can_cancel": .bool(false), "question": .null,
    "task_plan": .null, "native_plan": .null, "limit_question": .null, "waiting_until": .null,
    "pending_messages": .integer(0), "publication": .null,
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
func view(_ session: String) -> JSON {
  .object([
    "workspace": fixtureJSON(#"{"mode":"current","project":"/tmp","path":"/tmp","branch":null,"base_branch":null,"baseline_commit":null}"#),
    "control": fixtureControl(session), "timeline": fixturePage(), "storage": fixtureStorage(),
  ])
}

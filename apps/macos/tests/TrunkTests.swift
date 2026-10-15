import Foundation

private func source(_ attempt: Int64, _ role: String) -> String {
  #"{"attempt_id":\#(attempt),"role":"\#(role)","provider":"openai","model":"gpt-6-astra"}"#
}
private func chapter(
  _ attempt: Int64, role: String, name: String, symbol: String, started: Int64,
  ended: Int64? = nil, reason: String? = nil, handoff: String? = nil
) -> JSON {
  fixtureJSON(
    #"""
    {"attempt_id":\#(attempt),"source":\#(source(attempt, role)),"role_name":"\#(name)",
     "role_symbol":"\#(symbol)","planned_work":{"plan_revision":1,"responsibility":
     {"role":"\#(role)","scope":"\#(name) scope","acceptance":"done","requires_review":false}},
     "started_ms":\#(started),"ended_ms":\#(ended.map(String.init) ?? "null"),
     "end_reason":\#(reason.map { "\"\($0)\"" } ?? "null"),"assessment":null,
     "handoff":\#(handoff ?? "null")}
    """#)
}
private func row(_ seq: Int, attempt: Int64?, role: String = "implementation", kind: String,
  text: String = "", detail: String = "", payload: String? = nil, stream: String? = nil,
  reference: String? = nil
) -> JSON {
  var fields: [String: JSON] = [
    "seq": .integer(Int64(seq)), "at_ms": .integer(Int64(seq)),
    "source": attempt.map { fixtureJSON(source($0, role)) } ?? .null,
    "kind": .string(kind), "text": .string(text), "detail": .string(detail),
    "reference": reference.map(fixtureJSON) ?? .null, "truncated": .bool(false),
  ]
  if let payload { fields["payload"] = fixtureJSON(payload) }
  if let stream { fields["stream"] = fixtureJSON(stream) }
  return .object(fields)
}
private func tool(_ item: String, status: String, kind: String, path: String,
  additions: String = "null", deletions: String = "null"
) -> String {
  #"""
  {"kind":"tool","activity":{"turn_id":"t","item_id":"\#(item)","status":"\#(status)",
   "metadata":{"kind":"\#(kind)","targets":[{"path":"\#(path)","additions":\#(additions),
   "deletions":\#(deletions)}],"working_directory":null,"command":null}}}
  """#
}
private func check(_ id: Int64, after: Int64, state: String) -> JSON {
  fixtureJSON(
    #"""
    {"command_id":\#(id),"after_attempt_id":\#(after),"command":{"program":"pnpm",
     "args":["vitest"],"directory":"."},"working_directory":".","state":"\#(state)",
     "counts":null,"started_ms":5000,"ended_ms":5600,"duration_ms":600,"exit_code":1,
     "stdout":{"text":"","truncated":false},"stderr":{"text":"✕ retry","truncated":false}}
    """#)
}
private func page(
  _ entries: [JSON], seq: Int64, chapters: [JSON] = [], checks: [JSON] = [],
  messages: [JSON] = [], priorGap: Bool = false
) -> TimelinePage {
  guard case .object(var fields) = fixturePage(entries, seq: seq, capturing: true, state: "Running")
  else { fatalError() }
  fields["chapters"] = .array(chapters)
  fields["checks"] = .array(checks)
  fields["messages"] = .array(messages)
  fields["prior_history_unavailable"] = .bool(priorGap)
  return fixtureDecode(TimelinePage.self, .object(fields))
}
private func build(_ timeline: TimelineModel, lead: String?, running: Bool = true,
  question: String? = nil
) -> [TrunkItem] {
  var input = TrunkInput(
    task: timeline.task, rows: timeline.rows, chapters: timeline.chapters,
    checks: timeline.checks, messages: timeline.messages)
  input.leadRole = lead
  input.historyGap = timeline.historyGap
  input.running = running
  input.question = question
  return TrunkBuilder.items(input)
}

@main struct TrunkTests {
  static func main() {
    let handoff = #"{"from":"orchestrator","to":"implementation","reason":"원인이 맞음"}"#
    var timeline = TimelineModel()
    timeline.apply(
      page(
        [
          row(1, attempt: nil, kind: "task", text: "작업 요청", detail: "중복 청구를 막아 주세요"),
          row(2, attempt: 1, role: "orchestrator", kind: "answer", text: "계획을 세웠습니다"),
          row(3, attempt: 2, kind: "tool",
            payload: tool("a", status: "Running", kind: "modify", path: "src/retry.ts")),
          row(4, attempt: 2, kind: "tool",
            payload: tool("a", status: "Completed", kind: "modify", path: "src/retry.ts",
              additions: "38", deletions: "6")),
          row(5, attempt: 2, kind: "tool",
            payload: tool("b", status: "Completed", kind: "modify", path: "src/Button.tsx")),
          row(6, attempt: 2, kind: "tool",
            payload: tool("c", status: "Failed", kind: "command", path: ".")),
          row(7, attempt: 2, kind: "thinking", text: "생각 중",
            stream: #"{"turn_id":"t","item_id":"th","part":0,"operation":"replace","status":"complete","started_ms":null,"ended_ms":9000}"#),
          row(8, attempt: nil, kind: "task", text: "사용자 메시지", detail: "버튼은 그대로",
            reference: #"{"kind":"message","id":7}"#),
        ], seq: 8,
        chapters: [
          chapter(1, role: "orchestrator", name: "Lead", symbol: "compass", started: 100,
            ended: 200, reason: "continuing", handoff: handoff),
          chapter(2, role: "implementation", name: "Implementation", symbol: "code", started: 300,
            ended: 900, reason: "checks_failed_return"),
        ],
        checks: [check(5, after: 2, state: "failed")],
        messages: [fixtureJSON(#"{"message_id":7,"state":"pending","delivered_ms":null,"attempt_id":null}"#)]
      ))

    // The Lead is known only from the execution snapshot, never from the role name.
    let unknownLead = build(timeline, lead: nil)
    precondition(!unknownLead.contains { if case .lead = $0 { return true } else { return false } })
    let items = build(timeline, lead: "orchestrator")
    guard case .user(_, let request, _) = items[0], request == "중복 청구를 막아 주세요" else {
      fatalError("initial request first: \(items)")
    }
    guard case .lead(let lead) = items[1], lead.kind == .plan,
      lead.handoffName == "Implementation", lead.handoffSymbol == .code
    else { fatalError("plan lead: \(items[1])") }
    guard case .branch(let branch) = items[2] else { fatalError("branch: \(items[2])") }
    precondition(branch.title == "Implementation scope" && branch.symbol == .code)
    precondition(branch.state == .done && branch.endReason == .checksFailedReturn)

    // A tool item counts once at its latest status; failures stay separate. An ended
    // chapter's file chips replace its edit count.
    let tally = branch.blocks.compactMap { if case .tools(_, let t) = $0 { t } else { nil } }.first
    precondition(tally?.modified == 0 && tally?.failed == 1)

    // Line counts stay unknown unless the provider reported them.
    let files = branch.blocks.compactMap { if case .files(_, let f) = $0 { f } else { nil } }.first
    precondition(files?.first { $0.path == "src/retry.ts" }?.additions == 38)
    precondition(files?.first { $0.path == "src/Button.tsx" }?.additions == nil)

    // No observed start: thinking time is unknown, not zero.
    let thinking = branch.blocks.compactMap { if case .thinking(_, let s, _, _) = $0 { s } else { nil } }
    precondition(thinking.isEmpty)
    precondition(branch.blocks.contains { if case .thinking(_, nil, _, _) = $0 { true } else { false } })

    // Checks join the attempt they follow; a failed one keeps the branch open.
    precondition(branch.blocks.contains { if case .check(let c) = $0 { c.state == .failed } else { false } })
    precondition(!branch.foldedByDefault)

    guard case .user(_, let follow, let delivery) = items[3] else { fatalError("follow-up") }
    precondition(follow == "버튼은 그대로" && delivery == "다음 차례에 전달")

    // Chapters merge by attempt ID across pages; a later page updates, never appends.
    timeline.apply(
      page(
        [
          row(9, attempt: 3, role: "verification", kind: "tool",
            payload: tool("d", status: "Running", kind: "modify", path: "src/payments/retry.ts"))
        ], seq: 9,
        chapters: [
          chapter(2, role: "implementation", name: "Implementation", symbol: "code", started: 300,
            ended: 900, reason: "completed"),
          chapter(3, role: "verification", name: "Verification", symbol: "shield_check",
            started: 1000),
        ],
        checks: [check(5, after: 2, state: "passed")]))
    precondition(timeline.chapters.count == 3 && timeline.chapters[2]?.end_reason == .completed)
    precondition(timeline.checks.count == 1 && timeline.checks[5]?.state == .passed)
    let later = build(timeline, lead: "orchestrator", question: "정책을 알려 주세요")
    // Only the handoff that started the running attempt is shown as live.
    guard case .lead(let planLead) = later[1], !planLead.handoffLive else { fatalError("stale live") }
    guard case .branch(let finished) = later[2] else { fatalError() }
    precondition(finished.foldedByDefault)
    guard case .branch(let current) = later[4] else { fatalError("running: \(later)") }
    precondition(current.state == .now && current.liveLabel == "retry.ts 쓰는 중")
    // A running chapter shows no file chips or running-tool counts yet.
    precondition(!current.blocks.contains { if case .files = $0 { true } else { false } })
    precondition(!current.blocks.contains { if case .tools = $0 { true } else { false } })
    guard case .question(_, "정책을 알려 주세요") = later.last else { fatalError("question last") }

    // A running attempt with no rows yet still appears.
    var fresh = TimelineModel()
    fresh.apply(
      page([], seq: 1, chapters: [
        chapter(4, role: "explore", name: "Explore", symbol: "magnifying_glass", started: 10)
      ], priorGap: true))
    let freshItems = build(fresh, lead: "orchestrator")
    guard case .gap = freshItems.first, case .branch(let waiting) = freshItems.last,
      waiting.state == .now
    else { fatalError("gap and running branch: \(freshItems)") }

    // A failure outside any attempt is a problem node, not a plain notice.
    var failing = TimelineModel()
    failing.apply(page([row(1, attempt: nil, kind: "error", text: "quota refresh required")], seq: 1))
    guard case .problem(_, "quota refresh required") = build(failing, lead: nil).first else {
      fatalError("problem node")
    }

    // Shared notes become a notes block; the host caption is never shown as prose.
    // A question counts as passed only when a Lead handoff references its ID.
    let notesJSON = #"""
      [{"id":11,"attempt_id":2,"role":"implementation","note":{"kind":"fact","text":"키 없이 다시 보냄",
        "references":["src/retry.ts:88"],"target":null}},
       {"id":12,"attempt_id":2,"role":"implementation","note":{"kind":"question",
        "text":"재시도 상한이 지켜지는지","references":null,"target":"verification"}},
       {"id":13,"attempt_id":2,"role":"implementation","note":{"kind":"question",
        "text":"버튼 문구를 바꿀지","references":null,"target":"orchestrator"}}]
      """#
    guard case .object(var noteRow) = row(
      3, attempt: 2, kind: "explanation", text: "공유 작업 노트 · 모델의 주장")
    else { fatalError() }
    noteRow["notes"] = fixtureJSON(notesJSON)
    let passOn = #"{"from":"orchestrator","to":"verification","reason":"질문 넘김","note_refs":[12]}"#
    var noted = TimelineModel()
    noted.apply(
      page(
        [
          row(2, attempt: 2, kind: "answer", text: "고쳤어요"), .object(noteRow),
          row(4, attempt: 3, role: "orchestrator", kind: "answer", text: "확인했어요"),
        ], seq: 4,
        chapters: [
          chapter(1, role: "orchestrator", name: "Lead", symbol: "compass", started: 100,
            ended: 200, reason: "continuing", handoff: handoff),
          chapter(2, role: "implementation", name: "Implementation", symbol: "code", started: 300,
            ended: 900, reason: "completed"),
          chapter(3, role: "orchestrator", name: "Lead", symbol: "compass", started: 1000,
            ended: 1100, reason: "continuing", handoff: passOn),
          chapter(4, role: "verification", name: "Verification", symbol: "shield_check",
            started: 1200),
        ]))
    let notedItems = build(noted, lead: "orchestrator")
    guard case .branch(let writer) = notedItems.first(where: {
      if case .branch(let b) = $0 { return b.attemptID == 2 } else { return false }
    }) else { fatalError("noted branch: \(notedItems)") }
    precondition(!writer.blocks.contains {
      if case .prose(_, let text, _, _) = $0 { text.hasPrefix("공유 작업 노트") } else { false }
    })
    precondition(writer.notes.map(\.id) == [11, 12, 13])
    precondition(writer.notes[0].references == ["src/retry.ts:88"] && writer.notes[0].target == nil)
    precondition(writer.notes[1].target == "Verification" && writer.notes[1].targetSymbol == .shieldCheck)
    precondition(writer.notes[1].passed && !writer.notes[2].passed)
    precondition(writer.notes[2].target == "Lead")
    guard case .lead(let router) = notedItems.first(where: {
      if case .lead(let l) = $0 { return l.attemptID == 3 } else { return false }
    }) else { fatalError("routing lead") }
    precondition(router.handoffNotes.map(\.text) == ["재시도 상한이 지켜지는지"])

    // Durations format as minutes and seconds.
    precondition(Clock.format(134_000) == "2:14" && Clock.format(5_000) == "0:05")
  }
}

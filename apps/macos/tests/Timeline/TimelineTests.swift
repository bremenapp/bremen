import Foundation

@testable import NativeFixtures
@testable import Sitta

func json(_ value: String) -> JSON { try! JSONDecoder().decode(JSON.self, from: Data(value.utf8)) }
func entry(_ seq: Int, _ op: String, _ text: String, part: Int = 0, status: String = "streaming")
  -> JSON
{
  var value = fixtureEntry(seq)
  guard case .object(var fields) = value else { fatalError() }
  fields["source"] = json(
    #"{"attempt_id":1,"role":"worker","provider":"fixture","model":"fixture"}"#)
  fields["kind"] = .string("answer")
  fields["text"] = .string(text)
  fields["stream"] = .object([
    "turn_id": .string("turn"), "item_id": .string("item"), "part": .integer(Int64(part)),
    "operation": .string(op), "status": .string(status),
  ])
  value = .object(fields)
  return value
}
func page(_ entries: [JSON], seq: Int, capturing: Bool = true, state: String = "Running")
  -> TimelinePage
{
  fixtureDecode(
    TimelinePage.self, fixturePage(entries, seq: Int64(seq), capturing: capturing, state: state))
}
@main struct TimelineTests {
  static func main() throws {
    checkRowIndexAfterWindowChanges()
    // IDs must not pass through Double and lose precision.
    let id = json("9007199254740993")
    precondition(id.int == 9_007_199_254_740_993)
    let decoded = try JSONDecoder().decode(JSON.self, from: JSONEncoder().encode(id))
    precondition(decoded == id)
    var timeline = TimelineModel()
    let first = page(
      [entry(1, "start", ""), entry(2, "append", "second", part: 1), entry(3, "append", "first")],
      seq: 3)
    timeline.apply(first)
    timeline.apply(first)  // duplicate polling must not duplicate deltas
    precondition(timeline.rows.count == 1 && timeline.rows[0].text == "first\n\nsecond")
    timeline.apply(
      page([entry(4, "replace", "final"), entry(5, "end", "", status: "complete")], seq: 5))
    precondition(timeline.rows[0].text == "final" && timeline.rows[0].status == .complete)
    precondition(timeline.rows[0].notice.contains("Written"))
    timeline.apply(first)  // a stale page cannot roll the cursor back
    precondition(timeline.rows[0].text == "final")
    timeline = TimelineModel()
    timeline.apply(page([entry(8, "append", String(repeating: "가", count: 6000))], seq: 8))
    precondition(timeline.rows[0].partial && timeline.rows[0].truncated)
    precondition(timeline.rows[0].text.utf8.count <= TimelineModel.blockBytes)
    precondition(!timeline.rows[0].text.contains("�"))
    timeline.apply(page([], seq: 8, capturing: false, state: "Interrupted"))
    precondition(timeline.rows[0].status == .interrupted)
    timeline.apply(page([entry(9, "replace", "restored", status: "complete")], seq: 9))
    precondition(!timeline.rows[0].partial && !timeline.rows[0].truncated)
    let records: [JSON] = (10...220).map {
      fixtureEntry($0, text: "event")
    }
    timeline.apply(page(records, seq: 220))
    precondition(timeline.rows.count == 200 && timeline.omitted)
    var history = TimelineModel()
    let fragments = (1...10).map { entry($0, "append", String(repeating: "a", count: 8192)) }
    history.apply(page(fragments, seq: 10), combineStreams: false)
    precondition(history.rows.count == 10)
    precondition(history.rows.reduce(0) { $0 + $1.text.utf8.count } == 81_920)
    precondition(history.rows.allSatisfy { !$0.truncated })
    print("Native timeline checks passed")
  }
}

private func checkRowIndexAfterWindowChanges() {
  var timeline = TimelineModel()
  timeline.apply(page([entry(1, "start", ""), entry(2, "append", "old")], seq: 2))
  timeline.apply(page((3...205).map { fixtureEntry($0, text: "row-\($0)") }, seq: 205))
  precondition(timeline.rows.count == 200 && timeline.rows.first?.id == "event-6")
  timeline.apply(page([entry(206, "append", "new")], seq: 206))
  precondition(timeline.rows.last?.text == "new" && timeline.rows.last?.partial == true)
  let earlier = page([fixtureEntry(1), fixtureEntry(2)], seq: 2)
  timeline.prepend(earlier)
  timeline.apply(page([entry(207, "append", " tail")], seq: 207))
  precondition(timeline.rows.last?.text == "new tail")
  let pruned = fixtureDecode(TimelinePage.self, fixturePage([entry(208, "replace", "replacement")],
    seq: 208, omitted: 150, capturing: true, state: "Running"))
  timeline.apply(pruned)
  precondition(timeline.rows.last?.text == "replacement")
  precondition(timeline.rows.dropLast().allSatisfy { $0.lastSequence > 150 })
  precondition(Set(timeline.rows.map(\.id)).count == timeline.rows.count)
}

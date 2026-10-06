import Foundation

struct EventRow: Identifiable, Equatable {
  let id: String
  var source: String
  var kind: String
  var text: String
  var detail: String
  var reference: JSON
  var status = ""
  var partial = false
  var truncated = false
  var lastSequence: Int64 = 0
  var parts: [Int64: String] = [:]
  var bytes = 0
  var notice: String {
    [
      partial ? "앞부분 기록 없음" : "", truncated ? "일부 출력 생략" : "",
      ["streaming": "출력 중", "completed": "출력 완료", "interrupted": "출력 중단", "failed": "출력 실패"][status]
        ?? "",
    ]
    .filter { !$0.isEmpty }.joined(separator: " · ")
  }
}

// Bound the native presentation, preserve stream identities and make omissions
// visible. Stored execution evidence remains available through References.
struct TimelineModel {
  private(set) var rows: [EventRow] = []
  private(set) var omitted = false
  private var cursor: JSON = .null
  static let blockBytes = 16_384

  mutating func apply(_ page: JSON, combineStreams: Bool = true) {
    let next = page["cursor"]
    if cursor != .null
      && (cursor["journal"] != next["journal"] || cursor["task_id"] != next["task_id"])
    {
      return
    }
    if cursor != .null && next["seq"].int < cursor["seq"].int { return }
    if page["omitted_through"] != .null {
      omitted = true
      rows.removeAll { $0.lastSequence <= page["omitted_through"].int }
    }
    for entry in page["entries"].items {
      let sequence = entry["seq"].int
      if cursor != .null && sequence <= cursor["seq"].int { continue }
      let source = entry["source"]
      let stream = combineStreams ? entry["stream"] : .null
      let key =
        stream == .null
        ? "event-\(sequence)"
        : JSON.array([source["attempt_id"], stream["turn_id"], stream["item_id"], entry["kind"]])
          .pretty
      let index: Int
      if let found = rows.firstIndex(where: { $0.id == key }) {
        index = found
      } else {
        index = rows.count
        rows.append(
          EventRow(
            id: key,
            source: source == .null ? "Sitta" : "\(source["role"].text) · \(source["model"].text)",
            kind: entry["kind"].text, text: "", detail: entry["detail"].text,
            reference: entry["reference"],
            partial: stream != .null && !["start", "replace"].contains(stream["operation"].text)))
      }
      rows[index].lastSequence = sequence
      if stream == .null {
        let (text, cut) = Self.clip(entry["text"].text, to: Self.blockBytes)
        rows[index].text = text
        rows[index].truncated = cut || entry["truncated"].flag
        continue
      }
      let operation = stream["operation"].text
      if operation == "replace" {
        rows[index].parts = [:]
        rows[index].bytes = 0
        rows[index].partial = false
        rows[index].truncated = false
      }
      if operation == "append" || operation == "replace" {
        let part = stream["part"].int
        let separator = rows[index].parts[part] == nil && !rows[index].parts.isEmpty ? 2 : 0
        let available = Self.blockBytes - rows[index].bytes - separator
        if available >= 0 {
          let (text, cut) = Self.clip(entry["text"].text, to: available)
          rows[index].parts[part, default: ""] += text
          rows[index].bytes += separator + text.utf8.count
          rows[index].truncated = rows[index].truncated || cut
        } else {
          rows[index].truncated = true
        }
      }
      rows[index].text = rows[index].parts.keys.sorted().map { rows[index].parts[$0]! }.joined(
        separator: "\n\n")
      rows[index].status = stream["status"].text
      rows[index].truncated = rows[index].truncated || entry["truncated"].flag
    }
    if rows.count > 200 {
      rows.removeFirst(rows.count - 200)
      omitted = true
    }
    if !page["has_more"].flag
      && (!page["capture_unfinished"].flag
        || ["Blocked", "Interrupted", "Completed"].contains(page["task"]["state"].text))
    {
      for i in rows.indices where rows[i].status == "streaming" { rows[i].status = "interrupted" }
    }
    cursor = next
  }

  private static func clip(_ text: String, to limit: Int) -> (String, Bool) {
    let bytes = Array(text.utf8)
    guard bytes.count > limit else { return (text, false) }
    var end = limit
    while end > 0 && bytes[end] & 0xc0 == 0x80 { end -= 1 }
    return (String(decoding: bytes.prefix(end), as: UTF8.self), true)
  }
}

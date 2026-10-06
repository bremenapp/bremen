import Foundation

struct EventRow: Identifiable, Equatable {
  let id: String
  var source: String
  var kind: String
  var text: String
  var detail: String
  var reference: TimelineReference?
  var status: TimelineStream.Status?
  var partial = false
  var truncated = false
  var lastSequence: Int64 = 0
  var parts: [Int64: String] = [:]
  var bytes = 0
  var notice: String {
    let state: String =
      switch status {
      case .streaming: "출력 중"
      case .complete: "출력 완료"
      case .interrupted: "출력 중단"
      case nil: ""
      }
    return [
      partial ? "앞부분 기록 없음" : "", truncated ? "일부 출력 생략" : "",
      state,
    ]
    .filter { !$0.isEmpty }.joined(separator: " · ")
  }
}

// Bound the native presentation, preserve stream identities and make omissions
// visible. Stored execution evidence remains available through References.
struct TimelineModel {
  private(set) var rows: [EventRow] = []
  private(set) var omitted = false
  private var cursor: TimelineCursor?
  static let blockBytes = 16_384

  mutating func apply(_ page: TimelinePage, combineStreams: Bool = true) {
    let next = page.cursor
    if let cursor, cursor.journal != next.journal || cursor.task_id != next.task_id { return }
    if let cursor, next.seq < cursor.seq { return }
    if let through = page.omitted_through {
      omitted = true
      rows.removeAll { $0.lastSequence <= through }
    }
    for entry in page.entries {
      let sequence = entry.seq
      if let cursor, sequence <= cursor.seq { continue }
      let source = entry.source
      let stream = combineStreams ? entry.stream : nil
      let key =
        stream.map {
          JSON.array([
            source.map { .integer($0.attempt_id) } ?? .null,
            .string($0.turn_id), .string($0.item_id), .string(entry.kind),
          ]).pretty
        } ?? "event-\(sequence)"
      let index: Int
      if let found = rows.firstIndex(where: { $0.id == key }) {
        index = found
      } else {
        index = rows.count
        rows.append(
          EventRow(
            id: key,
            source: source.map { "\($0.role) · \($0.model)" } ?? "Sitta",
            kind: entry.kind, text: "", detail: entry.detail,
            reference: entry.reference,
            partial: stream.map { ![.start, .replace].contains($0.operation) } ?? false))
      }
      rows[index].lastSequence = sequence
      guard let stream else {
        let (text, cut) = Self.clip(entry.text, to: Self.blockBytes)
        rows[index].text = text
        rows[index].truncated = cut || entry.truncated
        continue
      }
      let operation = stream.operation
      if operation == .replace {
        rows[index].parts = [:]
        rows[index].bytes = 0
        rows[index].partial = false
        rows[index].truncated = false
      }
      if operation == .append || operation == .replace {
        let part = Int64(stream.part)
        let separator = rows[index].parts[part] == nil && !rows[index].parts.isEmpty ? 2 : 0
        let available = Self.blockBytes - rows[index].bytes - separator
        if available >= 0 {
          let (text, cut) = Self.clip(entry.text, to: available)
          rows[index].parts[part, default: ""] += text
          rows[index].bytes += separator + text.utf8.count
          rows[index].truncated = rows[index].truncated || cut
        } else {
          rows[index].truncated = true
        }
      }
      rows[index].text = rows[index].parts.keys.sorted().map { rows[index].parts[$0]! }.joined(
        separator: "\n\n")
      rows[index].status = stream.status
      rows[index].truncated = rows[index].truncated || entry.truncated
    }
    if rows.count > 200 {
      rows.removeFirst(rows.count - 200)
      omitted = true
    }
    if !page.has_more
      && (!page.capture_unfinished
        || ["Blocked", "Interrupted", "Completed"].contains(page.task.state))
    {
      for i in rows.indices where rows[i].status == .streaming { rows[i].status = .interrupted }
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

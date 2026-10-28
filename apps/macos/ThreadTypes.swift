import Foundation

// Rust owns the display values. Swift decodes them and supplies rendering helpers.

struct CommandRecord: Codable, NativeValue, Equatable, Identifiable {
  let id: String
  let command: String?
  let directory: String?
  let reference: TimelineReference?
  var running = false
  var failed = false
}

// What a stretch of tools did. Files are counted once each, by path; a read or
// edit with no reported path counts as its own file.
struct ToolTally: Codable, NativeValue, Equatable {
  var records: [CommandRecord] = []
  var read: Set<String> = []
  var searches = 0
  var modified: Set<String> = []
  var commands = 0
  var failed = 0
  var declined = 0
  enum Tone: String, Codable, Sendable, Equatable { case plain, failed, declined }
  struct Phrase: Codable, Sendable, Equatable {
    let verb: String
    let count: Int
    let noun: String
    var tone = Tone.plain
    var text: String { (verb.isEmpty ? "" : verb + " ") + "\(count) \(noun)" }
  }
}

struct ThreadRender: Codable, NativeValue, Equatable {
  var replies: [String: ThreadRender]? = nil
  var role: ThreadRole?
  var activity: [ThreadActivityLine] = []
  var work: [String: ThreadWorkSummary] = [:]
  var files: [FileTouch] = []
  var streaming = false
  var question_from: ThreadQuestionOrigin?
}
struct ThreadRole: Codable, NativeValue, Equatable {
  let id: String
  let name: String?
  let symbol: RoleSymbol?
}
struct ThreadQuestionOrigin: Codable, NativeValue, Equatable {
  let role: String
  let symbol: RoleSymbol
  // Whether that role's run ended in an error; nil in items stored before it was recorded.
  var failed: Bool?
}
struct ThreadActivityLine: Codable, NativeValue, Equatable, Identifiable {
  let id: String
  let verb: String
  let text: String
  let mono: Bool
  let failed: Bool
  let additions: UInt64?
  let deletions: UInt64?
}
struct ThreadWorkSummary: Codable, NativeValue, Equatable {
  var phrases: [ToolTally.Phrase] = []
  var commands: [CommandRecord] = []
  var thought = "Worked"
  var now = "Working"
}

struct FileTouch: Codable, NativeValue, Equatable {
  let path: String
  // Nil when the provider reports no verified line counts for this file.
  var additions: UInt64?
  var deletions: UInt64?
  var name: String { (path as NSString).lastPathComponent }
}

// The model that wrote a piece of Lead prose, named only when a conversation
// model may have written the user-facing text.
struct ProseAuthor: Codable, NativeValue, Equatable {
  let model: String
  let provider: String
}

enum TrunkBlock: Codable, NativeValue, Equatable, Identifiable {
  case prose(id: String, text: String, streaming: Bool, interrupted: Bool, author: ProseAuthor? = nil)
  // Seconds stay nil when the provider gave no observed start and end.
  case thinking(id: String, seconds: Int?, text: String, streaming: Bool)
  case tools(id: String, tally: ToolTally)
  case modelChange(id: String, text: String)
  // Bremen's own step between turns, such as an accepted decision.
  case status(id: String, text: String)
  // Command output, folded by default.
  case output(id: String, text: String, streaming: Bool)
  case error(id: String, text: String)
  case files(id: String, files: [FileTouch])
  case check(TimelineCheck)
  case roleCall(id: String, role: String, instructions: String)
  // A stretch of thinking, commands and output with no prose between, as one line.
  indirect case work(id: String, steps: [TrunkBlock])

  var id: String {
    switch self {
    case .prose(let id, _, _, _, _), .thinking(let id, _, _, _), .tools(let id, _),
      .modelChange(let id, _), .status(let id, _), .output(let id, _, _), .error(let id, _),
      .files(let id, _), .roleCall(let id, _, _), .work(let id, _):
      id
    case .check(let check): "check-\(check.command_id)"
    }
  }
}

extension [TrunkBlock] {
  // Every block with work stretches opened up, in order.
  var steps: [TrunkBlock] {
    flatMap { block -> [TrunkBlock] in
      if case .work(_, let steps) = block { return steps }
      return [block]
    }
  }
}

struct RoleReply: Codable, NativeValue, Equatable {
  let id: Int64
  let question: String
  let attempts: [TrunkBranch]
}

struct TrunkBranch: Codable, NativeValue, Equatable {
  enum State: String, Codable, Sendable, Equatable { case now, done }
  let attemptID: Int64
  var replies: [RoleReply]? = nil
  let title: String
  let role: String
  let symbol: RoleSymbol
  let model: String
  let provider: String
  // The effort the execution was admitted with; nil in items stored before it was recorded.
  var effort: Effort?
  let state: State
  let startedMs: Int64?
  let endedMs: Int64?
  let endReason: AttemptEndReason?
  let summary: String?
  // Earlier attempts of the same role on the same assigned scope.
  var redo = 0
  let blocks: [TrunkBlock]
  // What the running attempt is doing now, from its latest running tool.
  var liveLabel: String?

  var replyAttempts: [TrunkBranch] { (replies ?? []).flatMap(\.attempts) }
}

struct TrunkLead: Codable, NativeValue, Equatable {
  enum Kind: String, Codable, Sendable, Equatable { case plan, check, final, conversation }
  let attemptID: Int64
  // The model this Lead attempt ran on.
  var model = ""
  var provider = ""
  // The effort the execution was admitted with; nil in items stored before it was recorded.
  var effort: Effort?
  let kind: Kind
  let startedMs: Int64?
  let endedMs: Int64?
  var segmentID = ""
  let blocks: [TrunkBlock]
  let live: Bool
  // What the running Lead is doing now, from its latest running tool.
  var liveLabel: String?
}

enum TrunkItem: Codable, NativeValue, Equatable {
  // Product decision: a question up to 120 characters is the card's title, a longer one a paragraph.
  static let questionHeadingLength = 120
  case gap(id: String, text: String)
  case user(id: String, text: String, delivery: String?)
  case lead(TrunkLead)
  case branch(TrunkBranch)
  case notice(id: String, text: String)
  // A failure outside any attempt, drawn as a red node on the trunk.
  case problem(id: String, text: String)
  case question(id: String, text: String, author: ProseAuthor? = nil)

}

enum Clock {
  static func format(_ ms: Int64) -> String {
    let seconds = max(0, ms / 1000)
    if seconds < 60 { return "\(seconds)s" }
    if seconds < 3600 { return "\(seconds / 60)m \(seconds % 60)s" }
    return "\(seconds / 3600)h \(seconds % 3600 / 60)m"
  }
}

import Foundation
import Observation

// Revision compares are constant-sized; the full value remains available to the row.
struct TrunkEntry: Identifiable, Equatable {
  let value: TrunkItem
  let revision: UInt64
  let firstRevision: UInt64
  let markdown: [String: ParsedMarkdown]
  let summary: AttributedString?
  let summaryText: String?
  var id: String { value.id }
  static func == (lhs: Self, rhs: Self) -> Bool { lhs.id == rhs.id && lhs.revision == rhs.revision }
}

// One state object per item survives replacement and lazy row eviction. Explicit
// choices store the actual value, so a changed default cannot invert a choice.
@MainActor @Observable final class TrunkRowState {
  var expanded: Bool?
  var opened: Set<String> = []
  var instructionOpen = false
  var selectedChoice: Int?
  var arrivalConsumed = false
}
@MainActor final class TrunkState {
  private var rows: [String: TrunkRowState] = [:]
  func reconcile(_ entries: [TrunkEntry]) {
    // A new question starts with no choice. Merely scrolling it off screen
    // leaves the choice intact because it is still in the projection.
    if !entries.contains(where: { $0.id == "question" }) { rows["question"] = nil }
  }
  func row(_ id: String) -> TrunkRowState {
    if let row = rows[id] { return row }
    let row = TrunkRowState()
    rows[id] = row
    return row
  }
}

struct TrunkProjection {
  private var plan: TrunkBuilder.Plan?
  private var units: [TrunkBuilder.Unit: [TrunkItem]] = [:]
  private(set) var entries: [TrunkEntry] = []
  private var positions: [TrunkBuilder.Unit: [(offset: Int, index: Int)]] = [:]
  private var revision: UInt64 = 0
  private var leadRole: String?
  private var running = false
  private var question: String?
  private var chapterIndex: ChapterIndex?
  // Keep full construction separate from page insertion. Tests substitute this
  // pure builder to verify that history never takes the full-construction path.
  private let buildAll: (TrunkBuilder.Plan, TrunkInput) -> [TrunkBuilder.Unit: [TrunkItem]]
  init(buildAll: @escaping (TrunkBuilder.Plan, TrunkInput) -> [TrunkBuilder.Unit: [TrunkItem]] = Self.allItems) {
    self.buildAll = buildAll
  }
  static func allItems(_ plan: TrunkBuilder.Plan, _ input: TrunkInput) -> [TrunkBuilder.Unit: [TrunkItem]] {
    Dictionary(uniqueKeysWithValues: Set(plan.slots.map { $0.0 }).map {
      ($0, TrunkBuilder.items($0, plan: plan, input: input))
    })
  }

  mutating func prepend(_ input: TrunkInput, changes: TimelineModel.Changes) -> [TrunkEntry]? {
    apply(input, changes: changes, history: true, prepending: true)
  }

  // Returns nil when nothing displayed changed. History belongs to the opening
  // revision even if it arrives after live updates; no wall-clock grace period.
  mutating func update(_ input: TrunkInput, changes: TimelineModel.Changes, history: Bool = false) -> [TrunkEntry]? {
    apply(input, changes: changes, history: history, prepending: false)
  }

  private mutating func apply(_ input: TrunkInput, changes: TimelineModel.Changes, history: Bool,
    prepending: Bool) -> [TrunkEntry]? {
    let rebuild = plan == nil || (!prepending && changes.structure) || leadRole != input.leadRole
    let replan = rebuild || changes.rowOrder || prepending
    let previousLead = plan?.lastLead
    if replan { plan = TrunkBuilder.plan(input) }
    guard let plan else { return nil }
    let all = Set(plan.slots.map { $0.0 })
    var dirty = rebuild ? all : Set<TrunkBuilder.Unit>()
    if previousLead != plan.lastLead {
      if let previousLead { dirty.insert(.chapter(previousLead)) }
      if let lastLead = plan.lastLead { dirty.insert(.chapter(lastLead)) }
    }
    for unit in all {
      if units[unit] == nil { dirty.insert(unit) }
      switch unit {
      case .chapter(let id):
        if changes.attempts.contains(id)
          || (running != input.running && input.chapters[id]?.ended_ms == nil)
          || (question != input.question && id == plan.lastLead) { dirty.insert(unit) }
      case .row(let id):
        if changes.opening || changes.rows.contains(id) { dirty.insert(unit) }
      case .question:
        if question != input.question || !changes.rows.isEmpty { dirty.insert(unit) }
      case .gap: break
      }
    }
    if prepending, let before = chapterIndex, let after = input.chapterIndex {
      // Earlier facts can change a later chapter's plan/retry/author label.
      // Invalidate those dependencies individually, without rebuilding others.
      for (id, chapter) in input.chapters {
        if TrunkBuilder.isLead(chapter, input) {
          let role = chapter.source.role
          if (before.first[role] == id) != (after.first[role] == id)
            || before.hasConversation != after.hasConversation { dirty.insert(.chapter(id)) }
        } else if before.redo[id, default: 0] != after.redo[id, default: 0] {
          dirty.insert(.chapter(id))
        }
      }
      if before.hasConversation != after.hasConversation { dirty.insert(.question) }
    }
    chapterIndex = input.chapterIndex
    leadRole = input.leadRole; running = input.running; question = input.question
    guard !dirty.isEmpty else { return nil }
    if replan { units = units.filter { all.contains($0.key) } }
    dirty.formIntersection(all)
    var sameSlots = !replan
    if rebuild {
      units = buildAll(plan, input)
    } else {
      for unit in dirty {
        let next = TrunkBuilder.items(unit, plan: plan, input: input)
        if next.count != units[unit]?.count { sameSlots = false }
        units[unit] = next
      }
    }
    revision &+= 1
    let opening = entries.isEmpty || history
    if sameSlots {
      var changed = false
      // The common stream update replaces only this chapter's existing slots.
      for unit in dirty {
        for position in positions[unit] ?? [] {
          let value = units[unit]![position.offset]
          let old = entries[position.index]
          guard value != old.value else { continue }
          entries[position.index] = Self.entry(value, previous: old.id == value.id ? old : nil,
            revision: revision, opening: opening)
          changed = true
        }
      }
      return changed ? entries : nil
    }
    // Added/removed slots change journal order. Reuse every untouched entry,
    // parsing only new text, and rebuild the small slot index alongside it.
    let previous = Dictionary(uniqueKeysWithValues: entries.map { ($0.id, $0) })
    var next: [TrunkEntry] = []
    positions = [:]
    for (unit, offset) in plan.slots {
      guard let values = units[unit], offset < values.count else { continue }
      let value = values[offset]
      positions[unit, default: []].append((offset, next.count))
      if let old = previous[value.id], !dirty.contains(unit) || old.value == value {
        next.append(old)
      } else {
        next.append(Self.entry(value, previous: previous[value.id], revision: revision, opening: opening))
      }
    }
    guard next != entries else { return nil }
    entries = next
    return next
  }

  private static func entry(_ value: TrunkItem, previous old: TrunkEntry?, revision: UInt64,
    opening: Bool) -> TrunkEntry {
    var markdown: [String: ParsedMarkdown] = [:]
    let blocks: [TrunkBlock]
    switch value {
    case .lead(let lead): blocks = lead.blocks.steps
    case .branch(let branch): blocks = branch.blocks.steps
    default: blocks = []
    }
    for case .prose(_, let text, let streaming, _, _) in blocks {
      let live: Bool
      switch value {
      case .lead(let lead): live = lead.live
      case .branch(let branch): live = branch.state == .now
      default: live = false
      }
      let shown = streaming && live ? text + " ▍" : text
      markdown[shown] = markdown[shown] ?? old?.markdown[shown] ?? ParsedMarkdown(shown, keepLines: true)
    }
    var summary: AttributedString?
    var summaryText: String?
    if case .branch(let branch) = value,
      let text = branch.blocks.steps.reversed().compactMap({ block -> String? in
        guard case .prose(_, let text, _, _, _) = block else { return nil }
        let flat = text.split(whereSeparator: \.isNewline).joined(separator: " ").trimmingCharacters(in: .whitespaces)
        return flat.isEmpty ? nil : flat
      }).first {
      summaryText = text
      if old?.summaryText == text { summary = old?.summary }
      else { summary = markdown[text]?.inline[text] ?? ParsedMarkdown.inline(text) }
    }
    return TrunkEntry(value: value, revision: revision, firstRevision: old?.firstRevision ?? (opening ? 0 : revision),
      markdown: markdown, summary: summary, summaryText: summaryText)
  }
}

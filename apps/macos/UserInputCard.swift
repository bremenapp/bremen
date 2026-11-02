import SwiftUI

// Codex's official item/tool/requestUserInput. Answers belong to this live
// request's draft and question IDs; no option is selected by the app.
struct UserInputCard: View {
  let detail: JSON
  let respond: (ElicitationDecision, JSON?) -> Void
  let enabled: Bool
  @Bindable var draft: ElicitationDraft

  private var questions: [JSON] { detail["params"]["questions"].items }
  private var complete: Bool {
    !questions.isEmpty && questions.allSatisfy { draft.values[$0["id"].text]?.answered == true }
  }
  private var content: JSON {
    var answers: [String: JSON] = [:]
    for question in questions {
      let id = question["id"].text
      switch draft.values[id] {
      case .text(let text), .choice(let text):
        answers[id] = .object(["answers": .array([.string(text)])])
      default: break
      }
    }
    return .object(["answers": .object(answers)])
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      ForEach(Array(questions.enumerated()), id: \.offset) { _, question in
        let id = question["id"].text
        let options = question["options"].items
        Text(verbatim: question["question"].text).font(Typeface.text(15, .medium)).foregroundStyle(Palette.ink)
          .textSelection(.enabled).fixedSize(horizontal: false, vertical: true).frame(minHeight: 22)
          .padding(EdgeInsets(top: 10, leading: 10, bottom: 12, trailing: 10))
        ForEach(Array(options.enumerated()), id: \.offset) { index, option in
          let label = option["label"].text
          ChoiceRow(index: index + 1, title: label, note: option["description"].text,
            selected: draft.values[id] == .choice(label)) { draft.values[id] = .choice(label) }
        }
        if question["isOther"].flag || options.isEmpty {
          OwnAnswerRow(index: options.count + 1, prompt: "Type your own answer", text: Binding<String>(get: {
            if case .text(let value) = draft.values[id] { return value }
            return ""
          }, set: { draft.values[id] = .text($0) }), secret: question["isSecret"].flag) {
            if complete { respond(.accept, content) }
          }
        }
      }
      SheetFooter(skip: { respond(.decline, nil) }, enabled: enabled && complete) { respond(.accept, content) }
    }
    .disabled(!enabled)
  }
}

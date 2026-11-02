import SwiftUI

// A platform's own question: Codex's item/tool/requestUserInput or Claude's
// AskUserQuestion. Answers belong to this live request's draft; no option is
// selected by the app. Codex keys answers by question ID, Claude by question text.
struct UserInputCard: View {
  var claude = false
  let detail: JSON
  let respond: (ElicitationDecision, JSON?) -> Void
  let enabled: Bool
  @Bindable var draft: ElicitationDraft

  private var questions: [JSON] { (claude ? detail["params"]["input"] : detail["params"])["questions"].items }
  private func key(_ question: JSON) -> String { claude ? question["question"].text : question["id"].text }
  private var complete: Bool {
    !questions.isEmpty && questions.allSatisfy { draft.values[key($0)]?.answered == true }
  }
  private var content: JSON {
    var answers: [String: JSON] = [:]
    for question in questions {
      let id = key(question)
      switch draft.values[id] {
      case .text(let text), .choice(let text):
        answers[id] = claude ? .string(text) : .object(["answers": .array([.string(text)])])
      default: break
      }
    }
    return .object(["answers": .object(answers)])
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      ForEach(Array(questions.enumerated()), id: \.offset) { _, question in
        let id = key(question)
        let options = question["options"].items
        Text(verbatim: question["question"].text).font(Typeface.text(15, .medium)).foregroundStyle(Palette.ink)
          .textSelection(.enabled).fixedSize(horizontal: false, vertical: true).frame(minHeight: 22)
          .padding(EdgeInsets(top: 10, leading: 10, bottom: 12, trailing: 10))
        ForEach(Array(options.enumerated()), id: \.offset) { index, option in
          let label = option["label"].text
          ChoiceRow(index: index + 1, title: label, note: option["description"].text,
            selected: draft.values[id] == .choice(label)) { draft.values[id] = .choice(label) }
        }
        if claude || question["isOther"].flag || options.isEmpty {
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

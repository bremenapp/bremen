import AppKit
import Observation
import SwiftUI

// Modal cards and segmented choices drawn in the canvas style instead of the
// system dialogs and segmented control.

// One modal card at a time, drawn over the whole window by the root view.
// Any screen presents through the environment, so a card is never clipped to
// the panel that asked for it.
@Observable
final class ModalCenter {
  fileprivate var card: AnyView?
  fileprivate var inset: CGFloat = 0
  private var presentation = UUID()
  var isPresented: Bool { card != nil }
  private var onDismiss: (() -> Void)?

  func present<Card: View>(inset: CGFloat = 0, onDismiss: (() -> Void)? = nil, @ViewBuilder _ card: () -> Card) {
    self.onDismiss?()
    presentation = UUID()
    self.onDismiss = onDismiss
    self.inset = inset
    self.card = AnyView(card())
  }
  // Async saves may finish after their card was closed or replaced.
  func dismissAction() -> @MainActor @Sendable () -> Void {
    let expected = presentation
    return { [weak self] in
      guard let self, self.presentation == expected else { return }
      self.dismiss()
    }
  }
  func dismiss() {
    presentation = UUID()
    card = nil
    let done = onDismiss
    onDismiss = nil
    done?()
  }

  // A yes/no question. A destructive action gets the red button.
  // The task header and the sidebar row both move a task here.
  func confirmTrash(_ id: Int64, model: AppModel) {
    guard model.taskRows.contains(where: { $0.id == id }) else { return }
    confirm(
      title: "Move the task to Trash?",
      message: model.isChat(id)
        ? "A running chat stops. It can be restored for 30 days."
        : "A running task stops. History and \(Product.name)'s worktrees can be restored for 30 days; your project folder stays as it is.",
      action: "Move to Trash"
    ) { model.trashTask(id) }
  }
  func confirm(
    title: String, message: String, action: String, destructive: Bool = true,
    perform: @escaping () -> Void
  ) {
    present {
      DialogCard(title: title, message: message) {
        Button("Cancel") { self.dismiss() }
          .buttonStyle(DialogButton(kind: .secondary)).keyboardShortcut(.cancelAction)
        Button(action) {
          self.dismiss()
          perform()
        }
        .buttonStyle(DialogButton(kind: destructive ? .destructive : .primary))
        .keyboardShortcut(.defaultAction)
      }
    }
  }
}

extension View {
  // Hosts the window's modal card over a dimmed backdrop. Clicking the
  // backdrop or pressing Escape dismisses it.
  func modalHost(_ center: ModalCenter) -> some View {
    modifier(ModalHost(center: center)).environment(center)
  }
}

private struct ModalHost: ViewModifier {
  var center: ModalCenter
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  func body(content: Content) -> some View {
    content.overlay {
      ZStack {
        if let card = center.card {
          Color.black.opacity(0.18).ignoresSafeArea()
            .onTapGesture { center.dismiss() }
            .transition(.opacity)
          // The shadow belongs to the card's shape; on the whole card it would
          // also fall from every field and fill inside it.
          card
            .background(
              RoundedRectangle(cornerRadius: 12).fill(Palette.sheet).elevation(.modal))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Palette.rule))
            .transition(.scale(scale: 0.96).combined(with: .opacity))
            .onExitCommand { center.dismiss() }
            .accessibilityAddTraits(.isModal)
            .padding(center.inset)
        }
      }
      .animation(reduceMotion ? nil : Motion.spring, value: center.isPresented)
    }
  }
}

// The canvas dialog: the Bremen badge, a question, what happens, and buttons.
struct DialogCard<Buttons: View, Extra: View>: View {
  let title: String
  let message: String
  @ViewBuilder var extra: Extra
  @ViewBuilder var buttons: Buttons

  init(
    title: String, message: String, @ViewBuilder extra: () -> Extra = { EmptyView() },
    @ViewBuilder buttons: () -> Buttons
  ) {
    self.title = title
    self.message = message
    self.extra = extra()
    self.buttons = buttons()
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      ProductBadge(size: 32)
      Text(title).font(Typeface.text(14, .semibold)).foregroundStyle(Palette.ink)
        .fixedSize(horizontal: false, vertical: true)
      Text(message).font(Typeface.text(12.5)).foregroundStyle(Palette.ink).lineSpacing(2)
        .fixedSize(horizontal: false, vertical: true)
      extra
      HStack(spacing: 8) {
        Spacer()
        buttons
      }
      .padding(.top, 6)
    }
    .padding(18)
    .frame(width: 380, alignment: .leading)
  }
}

struct DialogButton: ButtonStyle {
  enum Kind { case primary, secondary, destructive }
  let kind: Kind
  @Environment(\.isEnabled) private var enabled
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .font(Typeface.text(12.5, .semibold))
      .foregroundStyle(label)
      .padding(.horizontal, 12).frame(height: 30)
      .background(RoundedRectangle(cornerRadius: 7).fill(fill))
      .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(kind == .secondary ? Palette.rule : .clear))
      .opacity(enabled ? (configuration.isPressed ? 0.8 : 1) : 0.4)
      .scaleEffect(configuration.isPressed && !reduceMotion ? 0.97 : 1)
      .animation(.easeOut(duration: Motion.quick), value: configuration.isPressed)
  }
  private var label: Color {
    switch kind {
    case .primary: Palette.onBrand
    case .secondary: Palette.ink
    case .destructive: .white
    }
  }
  private var fill: Color {
    switch kind {
    case .primary: Palette.brand
    case .secondary: Palette.sheet
    case .destructive: Palette.red
    }
  }
}

// Two or three choices with a pill that slides to the selected one.
struct SlidingSegments<Value: Hashable>: View {
  let options: [(value: Value, title: String)]
  @Binding var selection: Value
  @Namespace private var pill
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    HStack(spacing: 0) {
      ForEach(Array(options.enumerated()), id: \.offset) { _, option in
        let on = option.value == selection
        Button {
          selection = option.value
        } label: {
          Text(option.title).font(Typeface.text(12, on ? .semibold : .regular))
            .foregroundStyle(on ? Palette.ink : Palette.fog).lineLimit(1)
            .padding(.horizontal, 8).frame(maxWidth: .infinity).frame(height: 26)
            .background {
              if on {
                RoundedRectangle(cornerRadius: 6).fill(Palette.card).elevation(.card)
                  .matchedGeometryEffect(id: "pill", in: pill)
              }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
      }
    }
    .padding(2)
    .background(RoundedRectangle(cornerRadius: 8).fill(Palette.soft))
    .animation(reduceMotion ? nil : Motion.spring, value: selection)
  }
}

// Status marks differ by shape, so they read in grayscale and with any color
// blindness. Work in progress: an arc that turns while it is shown.
struct Spinner: View {
  var size: CGFloat = 10
  var color: Color = Palette.ink
  // Also swells to 1.3x and back, for the line of the role that is working.
  var pulse = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  var body: some View {
    TurningArc(length: 0.72, lineWidth: 1.6, period: 0.9, color: color, pulse: pulse, moving: !reduceMotion)
      .frame(width: size, height: size)
      .accessibilityLabel("In progress")
  }
}

// A status mark arriving grows from 0.4x as it fades in, and shrinks as it
// leaves. SwiftUI's .scale transition does not reach the arc's AppKit view, but
// a scale recomputed on every frame of the transition does.
extension AnyTransition {
  static var mark: AnyTransition {
    .modifier(active: Grow(scale: 0.4), identity: Grow(scale: 1)).combined(with: .opacity)
  }
}
private struct Grow: ViewModifier, @MainActor Animatable {
  var scale: CGFloat
  var animatableData: CGFloat {
    get { scale }
    set { scale = newValue }
  }
  func body(content: Content) -> some View { content.scaleEffect(scale) }
}

// An AppKit view whose layers Core Animation moves without waking SwiftUI
// every frame (docs/product-contract.md#화면). It ignores the pointer, recolors with the
// window's appearance and restarts its animations when it joins a window,
// because Core Animation drops them when a layer leaves one.
class MotionView: NSView {
  override init(frame: NSRect) {
    super.init(frame: frame)
    wantsLayer = true
    setUp()
  }
  required init?(coder: NSCoder) { fatalError() }
  override func hitTest(_ point: NSPoint) -> NSView? { nil }
  override func viewDidChangeEffectiveAppearance() {
    super.viewDidChangeEffectiveAppearance()
    paint()
  }
  override func viewDidMoveToWindow() {
    super.viewDidMoveToWindow()
    paint()
    animate()
  }
  // Adds the view's layers once its own layer exists.
  func setUp() {}
  func paint() {}
  func animate() {}
  func resolved(_ color: Color) -> CGColor {
    var value = NSColor(color).cgColor
    effectiveAppearance.performAsCurrentDrawingAppearance { value = NSColor(color).cgColor }
    return value
  }
  // Changes layers at once, without Core Animation's implicit transitions.
  func still(_ change: () -> Void) {
    CATransaction.begin()
    CATransaction.setDisableActions(true)
    change()
    CATransaction.commit()
  }
}

// A repeating keyframe animation sampled from a function of time, so a layer
// follows the same formula the SwiftUI drawing used.
func sampled(_ keyPath: String, period: Double, samples: Int, at value: (Double) -> Any) -> CAKeyframeAnimation {
  let animation = CAKeyframeAnimation(keyPath: keyPath)
  animation.values = (0...samples).map { value(period * Double($0) / Double(samples)) }
  animation.duration = period
  animation.repeatCount = .infinity
  return animation
}
// The burning knob was drawn at 30 frames per second; its layers keep that rate.
let burnRate = CAFrameRateRange(minimum: 15, maximum: 30, preferred: 30)

// A stroked arc of a circle that turns clockwise once per period. Core
// Animation runs the turn outside the app, so a repeating SwiftUI animation
// does not redraw the window every frame (docs/product-contract.md#화면).
struct TurningArc: NSViewRepresentable {
  // The share of the circle that is drawn, from 0 to 1.
  let length: CGFloat
  let lineWidth: CGFloat
  let period: Double
  let color: Color
  var pulse = false
  let moving: Bool
  func makeNSView(context: Context) -> ArcView { ArcView() }
  func updateNSView(_ view: ArcView, context: Context) { view.show(self) }

  final class ArcView: MotionView {
    // The pulse scales the holder and the turn rotates the arc, both about the center.
    private let holder = CALayer()
    private let arc = CAShapeLayer()
    private var spec: TurningArc?

    override func setUp() {
      arc.fillColor = nil
      arc.lineCap = .round
      holder.addSublayer(arc)
      layer?.addSublayer(holder)
    }

    func show(_ next: TurningArc) {
      let old = spec
      spec = next
      if old?.length != next.length || old?.lineWidth != next.lineWidth { needsLayout = true }
      if old?.color != next.color { paint() }
      if old?.moving != next.moving || old?.pulse != next.pulse || old?.period != next.period { animate() }
    }
    override func layout() {
      super.layout()
      guard let spec else { return }
      still {
        holder.frame = bounds
        arc.frame = holder.bounds
        arc.lineWidth = spec.lineWidth
        // Drawn in the layer's own coordinates, which put the origin at the bottom left.
        let path = CGMutablePath()
        path.addArc(
          center: CGPoint(x: bounds.midX, y: bounds.midY), radius: min(bounds.width, bounds.height) / 2,
          startAngle: 0, endAngle: -2 * .pi * spec.length, clockwise: true)
        arc.path = path
      }
    }
    override func paint() {
      guard let spec else { return }
      still { arc.strokeColor = resolved(spec.color) }
    }
    override func animate() {
      arc.removeAllAnimations()
      holder.removeAllAnimations()
      guard let spec, spec.moving, window != nil else { return }
      let turn = CABasicAnimation(keyPath: "transform.rotation.z")
      turn.fromValue = 0
      turn.toValue = -2 * Double.pi
      turn.duration = spec.period
      turn.repeatCount = .infinity
      arc.add(turn, forKey: "turn")
      guard spec.pulse else { return }
      let swell = CABasicAnimation(keyPath: "transform.scale")
      swell.fromValue = 1
      swell.toValue = 1.3
      swell.duration = 0.8
      swell.timingFunction = CAMediaTimingFunction(name: .easeOut)
      swell.autoreverses = true
      swell.repeatCount = .infinity
      holder.add(swell, forKey: "swell")
    }
  }
}

// Work under way: a line whose words a soft light passes over, left to right, again
// and again. Core Animation draws the words and moves the light, so a working line
// costs no SwiftUI frames; with Reduce Motion the words stand still.
struct SweepText: View {
  struct Run: Equatable {
    let text: String
    var mono = false
    var color: Color = Palette.fog
  }
  let runs: [Run]
  var size: CGFloat = 12.5
  // An AppKit view has no text baseline for SwiftUI; give it the one its words sit
  // on, so it lines up with the chevron and the text beside it.
  var body: some View {
    let ascent = runs.map { ($0.mono ? Typeface.nsMono(size - 1) : Typeface.nsText(size)).ascender }.max() ?? 0
    SweepLayer(runs: runs, size: size)
      .alignmentGuide(.firstTextBaseline) { _ in ceil(ascent) }
      .alignmentGuide(.lastTextBaseline) { _ in ceil(ascent) }
  }
}

private struct SweepLayer: NSViewRepresentable {
  typealias Run = SweepText.Run
  let runs: [Run]
  let size: CGFloat
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  func makeNSView(context: Context) -> LineView { LineView() }
  func updateNSView(_ view: LineView, context: Context) { view.show(self, moving: !reduceMotion) }
  func sizeThatFits(_ proposal: ProposedViewSize, nsView: LineView, context: Context) -> CGSize? {
    let natural = nsView.natural(self)
    return CGSize(width: min(natural.width, proposal.width ?? natural.width), height: natural.height)
  }

  final class LineView: MotionView {
    private let words = CATextLayer()
    private let lit = CALayer()
    private let glyphs = CATextLayer()
    private let band = CAGradientLayer()
    private var spec: SweepLayer?
    private var moving = true

    override func setUp() {
      for text in [words, glyphs] {
        text.truncationMode = .middle
        text.isWrapped = false
      }
      band.startPoint = CGPoint(x: 0, y: 0.5)
      band.endPoint = CGPoint(x: 1, y: 0.5)
      // The light moves inside a still layer cut to the letters.
      lit.mask = glyphs
      lit.addSublayer(band)
      layer?.addSublayer(words)
      layer?.addSublayer(lit)
    }
    func show(_ next: SweepLayer, moving: Bool) {
      let changed = spec != nil && (spec!.runs != next.runs || spec!.size != next.size)
      spec = next
      self.moving = moving
      paint()
      if changed { needsLayout = true }
      animate()
    }
    func natural(_ spec: SweepLayer) -> CGSize {
      let size = string(spec, plain: false).size()
      return CGSize(width: ceil(size.width), height: ceil(size.height))
    }
    private func string(_ spec: SweepLayer, plain: Bool) -> NSAttributedString {
      let out = NSMutableAttributedString()
      for run in spec.runs {
        let font = run.mono ? Typeface.nsMono(spec.size - 1) : Typeface.nsText(spec.size)
        let color = plain ? CGColor.black : resolved(run.color)
        out.append(NSAttributedString(string: run.text, attributes: [.font: font, .foregroundColor: color]))
      }
      return out
    }
    override func layout() {
      super.layout()
      let scale = window?.backingScaleFactor ?? 2
      still {
        for text in [words, glyphs] {
          text.frame = bounds
          text.contentsScale = scale
        }
        lit.frame = bounds
        band.frame = CGRect(x: -bounds.width, y: 0, width: bounds.width, height: bounds.height)
      }
      animate()
    }
    override func paint() {
      guard let spec else { return }
      let light = resolved(Palette.ink)
      still {
        words.string = string(spec, plain: false)
        glyphs.string = string(spec, plain: true)
        band.colors = [light.copy(alpha: 0)!, light, light.copy(alpha: 0)!]
      }
    }
    override func animate() {
      band.removeAllAnimations()
      lit.isHidden = !moving
      guard moving, window != nil, bounds.width > 0 else { return }
      let pass = CABasicAnimation(keyPath: "position.x")
      pass.fromValue = -bounds.width / 2
      pass.toValue = bounds.width * 1.5
      pass.duration = 1.6
      pass.repeatCount = .infinity
      band.add(pass, forKey: "pass")
    }
  }
}

// The user's turn: a filled amber dot.
struct TurnDot: View {
  var size: CGFloat = 7
  var body: some View { Circle().fill(Palette.turn).frame(width: size, height: size) }
}

// A problem: a red triangle.
struct ProblemMark: View {
  var size: CGFloat = 11
  var body: some View {
    Image(systemName: "exclamationmark.triangle.fill").font(.system(size: size)).foregroundStyle(Palette.red)
  }
}

// Saved evidence or the task's full diff, in a card over the window. Each
// changed file shows its colored patch.
struct DetailCard: View {
  let title: String
  let text: String
  let changes: WorkspaceChanges?
  let close: () -> Void

  var body: some View {
    VStack(spacing: 0) {
      HStack(spacing: 8) {
        Text(title).font(Typeface.text(14, .semibold)).foregroundStyle(Palette.ink)
        if let changes {
          Text("\(changes.files.count) files").font(Typeface.text(12)).foregroundStyle(Palette.fog)
        }
        Spacer()
        Button(action: close) {
          Image(systemName: "xmark").font(.system(size: 11, weight: .semibold)).foregroundStyle(Palette.ink)
        }
        .buttonStyle(.tactile(.ghost)).keyboardShortcut(.cancelAction).tip("Close")
      }
      .padding(.horizontal, 18).frame(height: 48)
      Rectangle().fill(Palette.rule).frame(height: 1)
      ScrollView([.vertical, .horizontal]) {
        VStack(alignment: .leading, spacing: 18) {
          if let changes {
            if changes.files.isEmpty {
              Text("No changed files").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
            }
            ForEach(changes.files, id: \.display_path) { file in
              VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                  Text(file.display_path).font(Typeface.mono(12, .semibold)).foregroundStyle(Palette.ink)
                  if let add = file.additions, add > 0 {
                    Text("+\(add)").font(Typeface.mono(11.5)).foregroundStyle(Palette.added)
                  }
                  if let del = file.deletions, del > 0 {
                    Text("−\(del)").font(Typeface.mono(11.5)).foregroundStyle(Palette.red)
                  }
                }
                if let patch = file.patch, !file.patch_omitted {
                  PatchText(patch: patch)
                } else {
                  Text("No preview. The file is binary or too large.").font(Typeface.text(12))
                    .foregroundStyle(Palette.fog)
                }
              }
            }
          } else {
            Text(text).font(Typeface.mono(11.5)).foregroundStyle(Palette.ink).textSelection(.enabled)
              .fixedSize()
          }
        }
        .padding(18)
        // A short diff starts at the top left instead of floating in the middle.
        .frame(minWidth: 760, minHeight: 511, alignment: .topLeading)
      }
    }
    .frame(width: 760, height: 560)
  }
}

// The rounded card that holds a message: the task's message box and the new-task
// request.
extension View {
  func inputCard() -> some View {
    clipShape(RoundedRectangle(cornerRadius: 12))
      .background(RoundedRectangle(cornerRadius: 12).fill(Palette.card))
      .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Palette.rule))
  }

  // A screen laid on the window's paper, one level below the cards on it.
  // The task column and review panel scroll inside their own frames and leave
  // the sheet unclipped, so the review capsule can fly between them.
  func onPaper(clip: Bool = true) -> some View {
    let shape = RoundedRectangle(cornerRadius: Elevation.radius, style: .continuous)
    return Group { if clip { clipShape(shape) } else { self } }
      .background(shape.fill(Palette.sheet).elevation(.sheet))
      .overlay(shape.strokeBorder(Palette.rule, lineWidth: 0.5))
  }
}

// Provider marks use the palette selected by host metadata.
struct ProviderMark: View {
  let provider: String
  var size: CGFloat = 6
  var body: some View {
    let colors = Palette.providerColors(provider)
    Group {
      if colors.count > 1 {
        Circle().fill(
          AngularGradient(
            stops: colors.enumerated().flatMap { index, color in
              [Gradient.Stop(color: color, location: Double(index) / Double(colors.count)),
               Gradient.Stop(color: color, location: Double(index + 1) / Double(colors.count))]
            }, center: .center, angle: .degrees(-90)))
      } else {
        Circle().fill(colors[0])
      }
    }
    .frame(width: size, height: size)
  }
}

// Reads the shown accounts' usage again now. While any of them is being read
// it turns into the progress arc.
struct UsageRefreshButton: View {
  let model: AppModel
  let usages: [ProviderUsage]
  private var reading: Bool {
    usages.contains { model.refreshingUsage.contains(UsageAccount(provider: $0.provider, account: $0.account)) }
  }
  var body: some View {
    Button { model.refreshUsage(usages, force: true) } label: {
      Group {
        if reading {
          Spinner(size: 10, color: Palette.fog)
        } else {
          Image(systemName: "arrow.clockwise").font(.system(size: 10.5, weight: .medium))
        }
      }
      .frame(width: 22, height: 22).contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.ghost, radius: 6)).foregroundStyle(Palette.fog)
    .disabled(reading || usages.isEmpty)
    .tip("Check usage now")
    .accessibilityLabel(reading ? "Checking usage" : "Check usage now")
  }
}

// Headings, lists, quotes, code fences, tables and paragraphs with inline styling.
// Model replies keep their line breaks; documents join wrapped lines.
extension AttributedString {
  // Markdown bold asks the font for a bold trait, which drops the Hangul cascade;
  // an explicit weight keeps Korean bold too.
  func weighted(_ size: CGFloat) -> AttributedString {
    var out = self
    for run in out.runs {
      guard var intent = run.inlinePresentationIntent, intent.contains(.stronglyEmphasized) else { continue }
      intent.remove(.stronglyEmphasized)
      out[run.range].inlinePresentationIntent = intent
      out[run.range].font = Typeface.text(size, .semibold)
    }
    return out
  }
}

struct ParsedMarkdown: Equatable {
  enum ColumnAlignment: Hashable { case leading, center, trailing }
  enum Block: Hashable {
    case heading(Int, String), item(String, String), quote(String), code(String), paragraph(String)
    case table([String], [ColumnAlignment], [[String]])
  }
  let blocks: [Block]
  let inline: [String: AttributedString]
  static func inline(_ text: String) -> AttributedString {
    guard var parsed = try? AttributedString(markdown: text, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))
    else { return AttributedString(text) }
    for run in parsed.runs where run.link != nil { parsed[run.range].underlineStyle = .single }
    return parsed
  }
  init(_ text: String, keepLines: Bool = false) {
    var out: [Block] = []
    var paragraph: [String] = []
    var code: [String]?
    func endParagraph() {
      if !paragraph.isEmpty { out.append(.paragraph(paragraph.joined(separator: keepLines ? "\n" : " "))) }
      paragraph = []
    }
    let lines = text.components(separatedBy: "\n")
    var index = 0
    while index < lines.count {
      let line = lines[index]
      index += 1
      if line.trimmingCharacters(in: .whitespaces).hasPrefix("```") {
        if let lines = code {
          out.append(.code(lines.joined(separator: "\n")))
          code = nil
        } else {
          endParagraph()
          code = []
        }
        continue
      }
      if code != nil { code!.append(line); continue }
      let trimmed = line.trimmingCharacters(in: .whitespaces)
      if trimmed.isEmpty { endParagraph(); continue }
      if index < lines.count, let columns = Self.tableColumns(lines[index]),
        (trimmed.contains("|") || lines[index].contains("|")),
        Self.tableCells(trimmed).count == columns.count {
        endParagraph()
        let header = Self.tableCells(trimmed)
        index += 1
        var rows: [[String]] = []
        while index < lines.count && !Self.startsBlock(lines[index]) {
          let cells = Self.tableCells(lines[index])
          rows.append(Array(cells.prefix(header.count)) + Array(repeating: "", count: max(0, header.count - cells.count)))
          index += 1
        }
        out.append(.table(header, columns, rows))
        continue
      }
      let number = trimmed.prefix { $0.isASCII && $0.isNumber }
      if let level = trimmed.firstIndex(where: { $0 != "#" }).map({ trimmed.distance(from: trimmed.startIndex, to: $0) }),
        (1...6).contains(level), trimmed.dropFirst(level).hasPrefix(" ")
      {
        endParagraph()
        out.append(.heading(level, String(trimmed.dropFirst(level + 1))))
      } else if trimmed.hasPrefix("- ") || trimmed.hasPrefix("* ") {
        endParagraph()
        out.append(.item("•", String(trimmed.dropFirst(2))))
      } else if !number.isEmpty, trimmed.dropFirst(number.count).hasPrefix(". ") {
        endParagraph()
        out.append(.item(number + ".", String(trimmed.dropFirst(number.count + 2))))
      } else if trimmed.hasPrefix("> ") {
        endParagraph()
        out.append(.quote(String(trimmed.dropFirst(2))))
      } else {
        paragraph.append(trimmed)
      }
    }
    if let lines = code { out.append(.code(lines.joined(separator: "\n"))) }
    endParagraph()
    blocks = out
    var parsed: [String: AttributedString] = [:]
    for block in out {
      switch block {
      case .heading(_, let text), .item(_, let text), .quote(let text), .paragraph(let text):
        if parsed[text] == nil { parsed[text] = Self.inline(text) }
      case .table(let header, _, let rows):
        for text in header + rows.flatMap({ $0 }) where parsed[text] == nil { parsed[text] = Self.inline(text) }
      case .code: break
      }
    }
    inline = parsed
  }

  // Pipes may be escaped even inside code spans. Keep other Markdown escapes
  // for the inline parser, and ignore optional outside borders.
  private static func tableCells(_ line: String) -> [String] {
    let line = line.trimmingCharacters(in: .whitespaces)
    var cells: [String] = []
    var cell = ""
    var escaped = false
    for character in line {
      if character == "|" && !escaped {
        cells.append(cell.trimmingCharacters(in: .whitespaces))
        cell = ""
      } else {
        if character == "|" && escaped { cell.removeLast() }
        cell.append(character)
      }
      escaped = character == "\\" ? !escaped : false
    }
    cells.append(cell.trimmingCharacters(in: .whitespaces))
    if cells.count > 1 && cells.first == "" { cells.removeFirst() }
    if cells.count > 1 && cells.last == "" { cells.removeLast() }
    return cells
  }
  private static func tableColumns(_ line: String) -> [ColumnAlignment]? {
    let cells = tableCells(line)
    var columns: [ColumnAlignment] = []
    for cell in cells {
      var content = cell[...]
      if content.hasPrefix(":") { content = content.dropFirst() }
      if content.hasSuffix(":") { content = content.dropLast() }
      guard !content.isEmpty && content.allSatisfy({ $0 == "-" }) else { return nil }
      columns.append(cell.hasSuffix(":") ? (cell.hasPrefix(":") ? .center : .trailing) : .leading)
    }
    return columns.isEmpty ? nil : columns
  }
  private static func startsBlock(_ line: String) -> Bool {
    let text = line.trimmingCharacters(in: .whitespaces)
    let number = text.prefix { $0.isASCII && $0.isNumber }
    return text.isEmpty || text.hasPrefix("```") || text.hasPrefix("#") || text.hasPrefix(">")
      || text.hasPrefix("- ") || text.hasPrefix("* ") || text.hasPrefix("+ ")
      || (!number.isEmpty && text.dropFirst(number.count).hasPrefix(". "))
  }

}

struct MarkdownText: View {
  let text: String
  var size: CGFloat = 13
  var lineSpacing: CGFloat = 3
  var keepLines = false
  var parsed: ParsedMarkdown? = nil
  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      let document = parsed ?? ParsedMarkdown(text, keepLines: keepLines)
      ForEach(Array(document.blocks.enumerated()), id: \.offset) { _, block in view(block, document: document) }
    }
    .lineSpacing(lineSpacing)
    .frame(maxWidth: .infinity, alignment: .leading)
  }

  @ViewBuilder private func view(_ block: ParsedMarkdown.Block, document: ParsedMarkdown) -> some View {
    let inline: (String) -> Text = { Text((document.inline[$0] ?? AttributedString($0)).weighted(size)) }
    switch block {
    case .heading(let level, let text):
      inline(text).font(Typeface.text(size + (level == 1 ? 5 : level == 2 ? 2 : 0.5), .semibold))
        .foregroundStyle(Palette.ink).padding(.top, level == 1 ? 0 : 4)
    case .item(let marker, let text):
      HStack(alignment: .firstTextBaseline, spacing: 8) {
        Text(marker).foregroundStyle(Palette.fog).monospacedDigit()
        inline(text)
      }
      .font(Typeface.text(size)).foregroundStyle(Palette.ink)
    case .quote(let text):
      inline(text).font(Typeface.text(size)).foregroundStyle(Palette.fog)
        .padding(.leading, 10).overlay(alignment: .leading) { Rectangle().fill(Palette.rule).frame(width: 3) }
    case .code(let text):
      Text(text).font(Typeface.mono(size - 1.5)).foregroundStyle(Palette.ink).lineSpacing(2)
        .padding(10).frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 8).fill(Palette.paper))
    case .paragraph(let text):
      inline(text).font(Typeface.text(size)).foregroundStyle(Palette.ink)
    case .table(let header, let columns, let rows):
      ScrollView(.horizontal) {
        Grid(alignment: .topLeading, horizontalSpacing: 0, verticalSpacing: 0) {
          GridRow {
            ForEach(header.indices, id: \.self) { column in
              tableCell(header[column], alignment: columns[column], header: true, document: document)
            }
          }
          .accessibilityElement(children: .combine).accessibilityAddTraits(.isHeader)
          Divider().gridCellUnsizedAxes(.horizontal)
          ForEach(rows.indices, id: \.self) { row in
            GridRow {
              ForEach(header.indices, id: \.self) { column in
                tableCell(rows[row][column], alignment: columns[column], header: false, document: document)
              }
            }
            .accessibilityElement(children: .combine)
            if row < rows.count - 1 { Divider().gridCellUnsizedAxes(.horizontal) }
          }
        }
        .background(Palette.paper)
        .clipShape(RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
      }
      .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
    }
  }

  private func tableCell(_ text: String, alignment: ParsedMarkdown.ColumnAlignment, header: Bool,
    document: ParsedMarkdown) -> some View {
    let edge: Alignment = switch alignment { case .leading: .leading; case .center: .center; case .trailing: .trailing }
    return Text(document.inline[text] ?? AttributedString(text))
      .font(Typeface.text(size, header ? .semibold : .regular)).foregroundStyle(Palette.ink)
      .fixedSize(horizontal: false, vertical: true)
      // Product decision: wrap long cells at 240 points; wider tables scroll horizontally.
      .frame(minWidth: 80, maxWidth: 240, alignment: edge)
      .padding(.horizontal, 10).padding(.vertical, 7)
  }
}

// Privacy & Security › Files & Folders, where macOS grants folder access.
struct FolderAccessButton: View {
  var body: some View {
    Button("Open Settings") {
      if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders") {
        NSWorkspace.shared.open(url)
      }
    }
    .buttonStyle(.tactile(.ghost)).font(Typeface.text(12, .semibold)).foregroundStyle(Palette.ink)
  }
}

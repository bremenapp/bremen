import AppKit
import SwiftUI

// Modal cards and segmented choices drawn in the canvas style (board 13)
// instead of the system dialogs and segmented control.

// One modal card at a time, drawn over the whole window by the root view.
// Any screen presents through the environment, so a card is never clipped to
// the panel that asked for it.
@MainActor
final class ModalCenter: ObservableObject {
  @Published fileprivate var card: AnyView?
  private var onDismiss: (() -> Void)?

  func present<Card: View>(onDismiss: (() -> Void)? = nil, @ViewBuilder _ card: () -> Card) {
    self.onDismiss?()
    self.onDismiss = onDismiss
    self.card = AnyView(card())
  }
  func dismiss() {
    card = nil
    let done = onDismiss
    onDismiss = nil
    done?()
  }

  // A yes/no question. A destructive action gets the red button.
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
    modifier(ModalHost(center: center)).environmentObject(center)
  }
}

private struct ModalHost: ViewModifier {
  @ObservedObject var center: ModalCenter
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
        }
      }
      .animation(reduceMotion ? nil : Motion.spring, value: center.card != nil)
    }
  }
}

// The canvas dialog: the nuthatch badge, a question, what happens, and buttons.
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
      RoundedRectangle(cornerRadius: 8).fill(Palette.brand).frame(width: 32, height: 32)
        .overlay(Mascot(size: 22)).accessibilityHidden(true)
      Text(title).font(Typeface.text(14, .semibold)).foregroundStyle(Palette.black)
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
    case .secondary: Palette.black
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
            .foregroundStyle(on ? Palette.black : Palette.fog).lineLimit(1)
            .padding(.horizontal, 10).frame(maxWidth: .infinity).frame(height: 24)
            .background {
              if on {
                RoundedRectangle(cornerRadius: 6).fill(Palette.sheet).elevation(.card)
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

// A usage cap as a booster gauge (canvas board 28): the filled part runs with
// brand chevrons and the value sits in the knob. At 100% the cap is gone and the
// knob burns. Drags stretch the knob; reaching the end ignites it once.
struct CapSlider: View {
  @Binding var value: Double
  var range: ClosedRange<Double> = 1...100
  // The window's current usage, marked under the track.
  var now: Double? = nil
  let label: String
  let commit: () -> Void
  @State private var dragging = false
  @State private var stretch: CGFloat = 0
  @State private var lastX: CGFloat?
  @State private var ignite = false
  @State private var pendingCommit: Task<Void, Never>?
  @FocusState private var focused: Bool
  @Environment(\.isEnabled) private var enabled
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  private var free: Bool { value >= range.upperBound }

  var body: some View {
    GeometryReader { geometry in
      let width = geometry.size.width
      let x = width * fraction(of: value)
      let knob: CGFloat = free ? 92 : 54
      ZStack(alignment: .leading) {
        Capsule().fill(Palette.rule).frame(height: 4)
        TimelineView(.animation(minimumInterval: 1 / 30, paused: reduceMotion || !free)) { context in
          Chevrons(phase: phase(context.date))
            .frame(width: max(0, x), height: free ? 8 : 6)
        }
        if let now {
          Image(systemName: "triangle.fill").font(.system(size: 6)).foregroundStyle(Palette.fog)
            .offset(x: width * fraction(of: min(max(now, range.lowerBound), range.upperBound)) - 3, y: 13)
            .help("Now \(Int(now.rounded()))%")
        }
        Knob(text: free ? "No cap" : "\(Int(value))%", free: free, focused: focused)
          .frame(width: knob, height: 24)
          .scaleEffect(x: 1 + stretch, y: 1 - stretch * 0.6)
          .scaleEffect(ignite ? 1.15 : 1)
          .offset(x: min(max(x - knob / 2, 0), width - knob))
      }
      .frame(maxHeight: .infinity)
      .contentShape(Rectangle())
      .gesture(
        DragGesture(minimumDistance: 0)
          .onChanged { drag in
            dragging = true
            // The knob leans into fast drags and settles when the pointer slows.
            if !reduceMotion, let lastX {
              let speed = min(abs(drag.location.x - lastX) / 40, 1)
              withAnimation(.interactiveSpring(response: 0.2, dampingFraction: 0.6)) { stretch = speed * 0.14 }
            }
            lastX = drag.location.x
            set(drag.location.x / max(width, 1))
          }
          .onEnded { _ in
            dragging = false
            lastX = nil
            withAnimation(reduceMotion ? nil : .spring(response: 0.35, dampingFraction: 0.45)) { stretch = 0 }
            commit()
          }
      )
    }
    .frame(height: 30)
    .opacity(enabled ? 1 : 0.4)
    .focusable().focused($focused).focusEffectDisabled()
    .onKeyPress(.leftArrow) { step(-1) }
    .onKeyPress(.rightArrow) { step(1) }
    .onChange(of: free) { was, now in
      guard now, !was, !reduceMotion else { return }
      withAnimation(.spring(response: 0.18, dampingFraction: 0.5)) { ignite = true }
      Task { @MainActor in
        try? await Task.sleep(for: .milliseconds(160))
        withAnimation(.spring(response: 0.3, dampingFraction: 0.6)) { ignite = false }
      }
    }
    .accessibilityElement()
    .accessibilityLabel(label)
    .accessibilityValue(free ? "No cap" : "\(Int(value))%")
    .accessibilityAdjustableAction { direction in
      _ = step(direction == .increment ? 1 : -1)
    }
  }

  // The chevrons slide with the value while capped and run on their own once free.
  private func phase(_ date: Date) -> CGFloat {
    free ? CGFloat(date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 1) * 46) : CGFloat(value * 2)
  }
  private func fraction(of value: Double) -> CGFloat {
    CGFloat((value - range.lowerBound) / (range.upperBound - range.lowerBound))
  }
  private var ticks: [Double] {
    stride(from: (range.lowerBound / 10).rounded(.up) * 10, through: range.upperBound, by: 10).map { $0 }
  }
  // Within 2 points of a tick the value lands on it, with a tap from the trackpad.
  private func set(_ fraction: CGFloat) {
    let raw = range.lowerBound + Double(min(max(fraction, 0), 1)) * (range.upperBound - range.lowerBound)
    let near = ticks.min { abs($0 - raw) < abs($1 - raw) }
    let next = near.map { abs($0 - raw) <= 2 ? $0 : raw.rounded() } ?? raw.rounded()
    if next != value, ticks.contains(next) {
      NSHapticFeedbackManager.defaultPerformer.perform(.alignment, performanceTime: .now)
    }
    value = next
  }
  private func step(_ delta: Double) -> KeyPress.Result {
    guard enabled else { return .ignored }
    value = min(max(value + delta, range.lowerBound), range.upperBound)
    // Held arrow keys save once, shortly after the last step.
    pendingCommit?.cancel()
    pendingCommit = Task { @MainActor in
      try? await Task.sleep(for: .milliseconds(400))
      guard !Task.isCancelled else { return }
      commit()
    }
    return .handled
  }
}

// The filled track: a brand bar with light chevrons, faint at the start.
private struct Chevrons: View {
  let phase: CGFloat
  var body: some View {
    Canvas { context, size in
      let bar = Path(roundedRect: CGRect(origin: .zero, size: size), cornerRadius: size.height / 2)
      context.fill(bar, with: .color(Palette.brand))
      context.clip(to: bar)
      let gap: CGFloat = 12, h = size.height
      var x = phase.truncatingRemainder(dividingBy: gap) - gap
      var marks = Path()
      while x < size.width {
        marks.move(to: CGPoint(x: x, y: h * 0.22))
        marks.addLine(to: CGPoint(x: x + h * 0.3, y: h / 2))
        marks.addLine(to: CGPoint(x: x, y: h * 0.78))
        x += gap
      }
      context.stroke(marks, with: .color(Palette.onBrand.opacity(0.7)),
        style: StrokeStyle(lineWidth: 1.4, lineCap: .round, lineJoin: .round))
    }
    .mask(LinearGradient(colors: [.black.opacity(0.35), .black], startPoint: .leading, endPoint: UnitPoint(x: 0.7, y: 0.5)))
  }
}

// The knob carries the value; with no cap it takes the brand color, burns and glows.
private struct Knob: View {
  let text: String
  let free: Bool
  let focused: Bool
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  var body: some View {
    TimelineView(.animation(minimumInterval: 1 / 30, paused: reduceMotion || !free)) { context in
      let t = context.date.timeIntervalSinceReferenceDate
      HStack(spacing: 5) {
        if free { Flame(time: reduceMotion ? 0 : t).frame(width: 12, height: 14) }
        Text(text).font(Typeface.text(12, .semibold)).monospacedDigit()
          .foregroundStyle(free ? Palette.onBrand : Palette.black).lineLimit(1).fixedSize()
          .contentTransition(.numericText())
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)
      .background(Capsule().fill(free ? Palette.brand : Palette.sheet))
      .overlay(Capsule().strokeBorder(Palette.brand, lineWidth: 1.5))
      .shadow(color: free ? Palette.brand.opacity(0.6) : .black.opacity(focused ? 0.3 : 0.12),
        radius: free ? 9 + 5 * sin(t * 3.9) : 3, y: free ? 0 : 1)
      .overlay(alignment: .top) { if free && !reduceMotion { Embers(time: t) } }
    }
  }
}

// Three flame layers flickering at their own pace.
private struct Flame: View {
  let time: TimeInterval
  var body: some View {
    ZStack(alignment: .bottom) {
      layer(Palette.onBrand, scale: 1, speed: 18, size: 1)
      layer(Palette.brand, scale: 0.66, speed: 23, size: 0.66)
      layer(Palette.onBrand, scale: 0.42, speed: 29, size: 0.4)
    }
  }
  private func layer(_ color: Color, scale: CGFloat, speed: Double, size: CGFloat) -> some View {
    FlameShape().fill(color)
      .scaleEffect(x: scale * (1 + 0.04 * sin(time * speed)), y: scale * (1 + 0.08 * sin(time * speed + 1)), anchor: .bottom)
      .rotationEffect(.degrees(3 * sin(time * speed * 0.7)), anchor: .bottom)
  }
}

struct FlameShape: Shape {
  func path(in r: CGRect) -> Path {
    func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: r.minX + x * r.width, y: r.minY + y * r.height) }
    var path = Path()
    path.move(to: p(0.54, 0.02))
    path.addCurve(to: p(0.86, 0.6), control1: p(0.6, 0.24), control2: p(0.86, 0.36))
    path.addCurve(to: p(0.5, 1), control1: p(0.86, 0.84), control2: p(0.69, 1))
    path.addCurve(to: p(0.14, 0.62), control1: p(0.3, 1), control2: p(0.14, 0.82))
    path.addCurve(to: p(0.34, 0.3), control1: p(0.14, 0.48), control2: p(0.24, 0.36))
    path.addCurve(to: p(0.45, 0.5), control1: p(0.35, 0.4), control2: p(0.39, 0.47))
    path.addCurve(to: p(0.54, 0.02), control1: p(0.42, 0.32), control2: p(0.47, 0.16))
    path.closeSubpath()
    return path
  }
}

// Sparks rising off the burning knob.
private struct Embers: View {
  let time: TimeInterval
  var body: some View {
    ZStack {
      ForEach(0..<3, id: \.self) { index in
        let phase = (time / 1.8 + Double(index) / 3).truncatingRemainder(dividingBy: 1)
        Circle().fill(Palette.brand).frame(width: 3.5, height: 3.5)
          .shadow(color: Palette.brand, radius: 2)
          .opacity(phase < 0.15 ? phase / 0.15 : 1 - phase)
          .offset(x: CGFloat(index - 1) * 10 + CGFloat(phase) * 6, y: -CGFloat(phase) * 22)
      }
    }
    .offset(x: -14)
    .allowsHitTesting(false)
  }
}

// An on/off switch in the canvas style: gray when off, black when on.
struct SwitchStyle: ToggleStyle {
  @Environment(\.isEnabled) private var enabled
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  func makeBody(configuration: Configuration) -> some View {
    Button {
      configuration.isOn.toggle()
    } label: {
      Capsule().fill(configuration.isOn ? Palette.brand : Palette.branch)
        .frame(width: 28, height: 16)
        .overlay(alignment: configuration.isOn ? .trailing : .leading) {
          // On, the track flips with the appearance, so the knob takes the sheet's tone.
          Circle().fill(configuration.isOn ? Palette.sheet : Color.white).shadow(color: .black.opacity(0.2), radius: 1, y: 1)
            .frame(width: 12, height: 12).padding(2)
        }
        .animation(reduceMotion ? nil : Motion.spring, value: configuration.isOn)
        .opacity(enabled ? 1 : 0.4)
    }
    .buttonStyle(.plain)
    .accessibilityAddTraits(.isToggle)
    .accessibilityValue(configuration.isOn ? "On" : "Off")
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

// A stroked arc of a circle that turns clockwise once per period. Core
// Animation runs the turn outside the app, so a repeating SwiftUI animation
// does not redraw the window every frame (docs/limitations.md).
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

  final class ArcView: NSView {
    // The pulse scales the holder and the turn rotates the arc, both about the center.
    private let holder = CALayer()
    private let arc = CAShapeLayer()
    private var spec: TurningArc?

    override init(frame: NSRect) {
      super.init(frame: frame)
      wantsLayer = true
      arc.fillColor = nil
      arc.lineCap = .round
      holder.addSublayer(arc)
      layer?.addSublayer(holder)
    }
    required init?(coder: NSCoder) { fatalError() }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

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
      CATransaction.begin()
      CATransaction.setDisableActions(true)
      holder.frame = bounds
      arc.frame = holder.bounds
      arc.lineWidth = spec.lineWidth
      // Drawn in the layer's own coordinates, which put the origin at the bottom left.
      let path = CGMutablePath()
      path.addArc(
        center: CGPoint(x: bounds.midX, y: bounds.midY), radius: min(bounds.width, bounds.height) / 2,
        startAngle: 0, endAngle: -2 * .pi * spec.length, clockwise: true)
      arc.path = path
      CATransaction.commit()
    }
    override func viewDidChangeEffectiveAppearance() {
      super.viewDidChangeEffectiveAppearance()
      paint()
    }
    // Core Animation drops a layer's animations when it leaves a window, and
    // the window's appearance decides the color.
    override func viewDidMoveToWindow() {
      super.viewDidMoveToWindow()
      paint()
      animate()
    }
    private func paint() {
      guard let spec else { return }
      CATransaction.begin()
      CATransaction.setDisableActions(true)
      effectiveAppearance.performAsCurrentDrawingAppearance { arc.strokeColor = NSColor(spec.color).cgColor }
      CATransaction.commit()
    }
    private func animate() {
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

// The user's turn: a filled amber dot.
struct TurnDot: View {
  var size: CGFloat = 8
  var body: some View {
    Circle().fill(Palette.Turn.fill).overlay(Circle().strokeBorder(Palette.Turn.edge, lineWidth: 1))
      .frame(width: size, height: size)
  }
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
        Text(title).font(Typeface.text(14, .semibold)).foregroundStyle(Palette.black)
        if let changes {
          Text("\(changes.files.count) files").font(Typeface.text(12)).foregroundStyle(Palette.fog)
        }
        Spacer()
        Button(action: close) {
          Image(systemName: "xmark").font(.system(size: 11, weight: .semibold)).foregroundStyle(Palette.ink)
        }
        .buttonStyle(.tactile(.ghost)).keyboardShortcut(.cancelAction).help("Close")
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
                  Text(file.display_path).font(Typeface.mono(12, .semibold)).foregroundStyle(Palette.black)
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

// The rounded card that holds a message: the task's message box, the new-task
// request and the card that replaces it while the workspace is made. Emphasis
// marks a reply the Lead is waiting for.
extension View {
  func inputCard(emphasis: Bool = false) -> some View {
    clipShape(RoundedRectangle(cornerRadius: 20))
      .background(RoundedRectangle(cornerRadius: 20).fill(Palette.sheet).elevation(.floating))
      .overlay(
        RoundedRectangle(cornerRadius: 20).strokeBorder(
          emphasis ? Palette.brand : Palette.rule, lineWidth: emphasis ? 1.5 : 1))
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

// Models grouped by provider and account, each marked with the provider's
// color. A provider with several accounts gets one section per account, so a
// choice names both the model and the account it runs on.
struct ModelMenuItems: View {
  let capabilities: [ModelCapability]
  var checked: ModelIdentity? = nil
  let choose: (ModelCapability) -> Void

  private struct Group: Identifiable {
    let provider: String
    let account: String
    let title: String
    let items: [ModelCapability]
    var id: String { provider + "/" + account }
  }

  private var groups: [Group] {
    var keys: [(String, String)] = []
    for capability in capabilities
    where !keys.contains(where: { $0 == (capability.model.provider, capability.model.account) }) {
      keys.append((capability.model.provider, capability.model.account))
    }
    let rank = ["anthropic": 0, "openai": 1, "google": 2]
    keys.sort { (rank[$0.0] ?? 9, $0.1) < (rank[$1.0] ?? 9, $1.1) }
    return keys.map { provider, account in
      let items = capabilities.filter { $0.model.provider == provider && $0.model.account == account }
      let several = keys.filter { $0.0 == provider }.count > 1
      let label = items.first?.account_label ?? "Default"
      let name = ProviderName.text(provider)
      return Group(provider: provider, account: account, title: several ? "\(name) · \(label)" : name, items: items)
    }
  }

  var body: some View {
    ForEach(groups) { group in
      Section(group.title) {
        ForEach(group.items, id: \.model) { capability in
          Toggle(
            isOn: Binding(get: { checked == capability.model }, set: { _ in choose(capability) })
          ) {
            Label { Text(capability.model.model) } icon: { ProviderDot.image(group.provider) }
          }
        }
      }
    }
  }

  // The account a model runs on, when its provider has more than one.
  static func accountLabel(_ model: ModelIdentity, in capabilities: [ModelCapability]) -> String? {
    let accounts = Set(capabilities.filter { $0.model.provider == model.provider }.map(\.model.account))
    guard accounts.count > 1 else { return nil }
    return capabilities.first { $0.model == model }?.account_label ?? "Default"
  }
}

// A colored dot as a non-template image; menus otherwise draw icons in one tone.
@MainActor enum ProviderDot {
  private static var cache: [String: NSImage] = [:]
  static func image(_ provider: String) -> Image {
    if let image = cache[provider] { return Image(nsImage: image) }
    let colors = ProviderMark.multicolor(provider)
      ? Palette.google.map { NSColor($0) } : [NSColor(Palette.provider(provider))]
    let image = NSImage(size: NSSize(width: 12, height: 12), flipped: false) { rect in
      let dot = rect.insetBy(dx: 2.5, dy: 2.5)
      let center = NSPoint(x: dot.midX, y: dot.midY)
      for (index, color) in colors.enumerated() {
        color.setFill()
        let path = NSBezierPath()
        if colors.count == 1 {
          path.appendOval(in: dot)
        } else {
          let start = 90 - CGFloat(index) * 360 / CGFloat(colors.count)
          path.move(to: center)
          path.appendArc(
            withCenter: center, radius: dot.width / 2, startAngle: start,
            endAngle: start - 360 / CGFloat(colors.count), clockwise: true)
          path.close()
        }
        path.fill()
      }
      return true
    }
    image.isTemplate = false
    cache[provider] = image
    return Image(nsImage: image)
  }
}

// A provider's dot: one color, or Google's four for Antigravity.
struct ProviderMark: View {
  let provider: String
  var size: CGFloat = 6
  static func multicolor(_ provider: String) -> Bool {
    ["google", "gemini", "antigravity"].contains(provider)
  }
  var body: some View {
    Group {
      if Self.multicolor(provider) {
        Circle().fill(
          AngularGradient(
            stops: Palette.google.enumerated().flatMap { index, color in
              [Gradient.Stop(color: color, location: Double(index) / 4),
               Gradient.Stop(color: color, location: Double(index + 1) / 4)]
            }, center: .center, angle: .degrees(-90)))
      } else {
        Circle().fill(Palette.provider(provider))
      }
    }
    .frame(width: size, height: size)
  }
}

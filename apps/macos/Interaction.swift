import AppKit
import SwiftUI

// Every clickable thing answers the pointer: a quiet fill on hover, a deeper one
// while pressed, and nothing when disabled. Small controls also give a short
// press; Reduce Motion keeps the fills and drops the scale.
struct Tactile: ButtonStyle {
  enum Kind {
    // Rows, cards and other large targets: fill only.
    case row
    // Text and icon buttons without their own box: the fill reaches a little
    // past the label.
    case ghost
    // Filled black buttons: they lighten instead of taking a fill.
    case solid
  }
  var kind: Kind = .row
  var radius: CGFloat = 6

  func makeBody(configuration: Configuration) -> some View {
    TactileBody(configuration: configuration, kind: kind, radius: radius)
  }
}

extension ButtonStyle where Self == Tactile {
  static var tactile: Tactile { Tactile() }
  static func tactile(_ kind: Tactile.Kind, radius: CGFloat = 6) -> Tactile {
    Tactile(kind: kind, radius: radius)
  }
}

private struct TactileBody: View {
  let configuration: ButtonStyleConfiguration
  let kind: Tactile.Kind
  let radius: CGFloat
  @State private var hovering = false
  @Environment(\.isEnabled) private var enabled
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    configuration.label
      .background {
        if kind == .ghost {
          RoundedRectangle(cornerRadius: radius).fill(Palette.ink.opacity(fill))
            .padding(.horizontal, -6).padding(.vertical, -3)
        }
      }
      .overlay {
        if kind == .row {
          RoundedRectangle(cornerRadius: radius).fill(Palette.ink.opacity(fill)).allowsHitTesting(false)
        }
      }
      .opacity(kind == .solid && active ? (pressed ? 0.78 : 0.88) : 1)
      .scaleEffect(kind != .row && pressed && !reduceMotion ? 0.96 : 1)
      .onHover { hovering = $0 }
      .animation(.easeOut(duration: Motion.quick), value: hovering)
      .animation(.easeOut(duration: Motion.quick), value: configuration.isPressed)
  }

  private var pressed: Bool { enabled && configuration.isPressed }
  private var active: Bool { enabled && (hovering || configuration.isPressed) }
  private var fill: Double { pressed ? 0.1 : (enabled && hovering ? 0.055 : 0) }
}

// Numbers that change while on screen roll to the new value; the first render
// shows the value as is.
extension View {
  func rolling(_ value: Double?) -> some View { modifier(Rolling(value: value)) }
}

private struct Rolling: ViewModifier {
  let value: Double?
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  func body(content: Content) -> some View {
    content.contentTransition(.numericText(value: value ?? 0))
      .animation(reduceMotion ? nil : Motion.ease, value: value)
  }
}

extension View {
  func editorFind() -> some View { modifier(EditorFind()) }
}

private struct EditorFind: ViewModifier {
  @State private var presented = false
  func body(content: Content) -> some View {
    content.replaceDisabled(true).findNavigator(isPresented: $presented)
      // Keep a line of text visible beneath the find bar in compact composers.
      .frame(minHeight: presented ? 44 : nil)
  }
}

// Message boxes: Return sends, Shift- or Option-Return adds a line. A Hangul
// syllable still being composed is committed into the draft first so it is
// not lost. `send` decides whether anything goes out.
extension View {
  func sendsOnReturn(_ draft: Binding<String>, send: @escaping () -> Void) -> some View {
    onKeyPress(.return, phases: .down) { press in
      if press.modifiers.contains(.shift) || press.modifiers.contains(.option) { return .ignored }
      // The find bar's field editor keeps its own Return behavior.
      guard let editor = NSApp.keyWindow?.firstResponder as? NSTextView, !editor.isFieldEditor
      else { return .ignored }
      if editor.hasMarkedText() {
        editor.unmarkText()
        draft.wrappedValue = editor.string
      }
      send()
      return .handled
    }
  }
}

// The Lead's suggested next instruction: plain Tab copies it into an empty
// draft and leaves the caret at the end. It never sends. Tab with a modifier,
// during IME composition or without a suggestion keeps its usual meaning.
extension View {
  func acceptsSuggestion(_ suggestion: String?, into draft: Binding<String>) -> some View {
    onKeyPress(.tab, phases: .down) { press in
      guard let suggestion, draft.wrappedValue.isEmpty,
        press.modifiers.subtracting(.capsLock).isEmpty,
        let editor = NSApp.keyWindow?.firstResponder as? NSTextView, !editor.isFieldEditor, !editor.hasMarkedText()
      else { return .ignored }
      draft.wrappedValue = suggestion
      // The text view takes the new string on the next update; move the caret after it.
      Task {
        editor.setSelectedRange(NSRange(location: (editor.string as NSString).length, length: 0))
      }
      return .handled
    }
  }
}

// TextEditor starts text after the text container's 5pt line padding; a
// placeholder drawn at 0 sits under the caret.
enum EditorInset {
  static let leading: CGFloat = 5
}

// Hints are Bremen's own tip: one ink line under the control after a short
// rest, gone on leaving or clicking. An AppKit view behind the control tracks
// the pointer, which also works in the sidebar's lazy lists where SwiftUI's
// .help did not show. The text is the control's accessibility help too.
extension View {
  @ViewBuilder func tip(_ text: String) -> some View {
    if text.isEmpty { self } else { background(TipAnchor(text: text)).accessibilityHint(text) }
  }
}
private struct TipAnchor: NSViewRepresentable {
  let text: String
  func makeNSView(context: Context) -> TipView { TipView(text: text) }
  func updateNSView(_ view: TipView, context: Context) { view.text = text }
  static func dismantleNSView(_ view: TipView, coordinator: ()) { view.hide() }
}

final class TipView: NSView {
  var text: String { didSet { if TipPanel.shared.owner === self { TipPanel.shared.show(text, under: self) } } }
  private var pending: Task<Void, Never>?
  init(text: String) {
    self.text = text
    super.init(frame: .zero)
  }
  required init?(coder: NSCoder) { nil }

  override func updateTrackingAreas() {
    super.updateTrackingAreas()
    trackingAreas.forEach(removeTrackingArea)
    addTrackingArea(
      NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect], owner: self))
  }
  override func hitTest(_ point: NSPoint) -> NSView? { nil }
  override func mouseEntered(with event: NSEvent) {
    pending?.cancel()
    // A tip already showing moves at once, as the system's tooltips do.
    let delay = Duration.milliseconds(TipPanel.shared.isVisible ? 50 : 600)
    pending = Task { [weak self] in
      do { try await Task.sleep(for: delay, clock: .suspending) } catch { return }
      guard !Task.isCancelled, let self, self.window?.isKeyWindow == true else { return }
      TipPanel.shared.show(self.text, under: self)
    }
    TipPanel.shared.watchClicks()
  }
  override func mouseExited(with event: NSEvent) { hide() }
  override func viewWillMove(toWindow newWindow: NSWindow?) {
    if newWindow == nil { hide() }
  }
  func hide() {
    pending?.cancel()
    pending = nil
    if TipPanel.shared.owner === self { TipPanel.shared.hide() }
  }
}

private final class TipPanel {
  static let shared = TipPanel()
  private(set) weak var owner: TipView?
  private let panel: NSPanel
  private let host = NSHostingView(rootView: TipLabel(text: ""))
  private var clicks: Any?
  var isVisible: Bool { panel.isVisible }

  private init() {
    panel = NSPanel(
      contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
    panel.isOpaque = false
    panel.backgroundColor = .clear
    panel.hasShadow = true
    panel.ignoresMouseEvents = true
    panel.level = .popUpMenu
    panel.contentView = host
  }

  func show(_ text: String, under view: TipView) {
    guard let window = view.window, let screen = window.screen ?? NSScreen.main else { return }
    owner = view
    host.rootView = TipLabel(text: text)
    let size = host.fittingSize
    let anchor = window.convertToScreen(view.convert(view.bounds, to: nil))
    let visible = screen.visibleFrame
    var origin = NSPoint(x: anchor.midX - size.width / 2, y: anchor.minY - size.height - 6)
    // Above the control when there is no room below it.
    if origin.y < visible.minY { origin.y = anchor.maxY + 6 }
    origin.x = min(max(origin.x, visible.minX + 4), visible.maxX - size.width - 4)
    panel.appearance = window.effectiveAppearance
    panel.setFrame(NSRect(origin: origin, size: size), display: true)
    panel.orderFront(nil)
  }
  func hide() {
    owner = nil
    panel.orderOut(nil)
  }
  // A click anywhere puts the tip away, like the system's.
  func watchClicks() {
    guard clicks == nil else { return }
    clicks = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown, .keyDown, .scrollWheel]) {
      [weak self] event in
      self?.hide()
      return event
    }
  }
}

// With macOS keyboard navigation on, every control takes focus, and a new
// window or popover focuses its first control before any key is pressed. Focus
// rings show from the first Tab until the next click, like the web's
// :focus-visible.
@MainActor @Observable final class KeyboardFocus {
  static let shared = KeyboardFocus()
  private(set) var visible = false
  @ObservationIgnored private var monitor: Any?

  func start() {
    guard monitor == nil else { return }
    monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .leftMouseDown, .rightMouseDown]) {
      [weak self] event in
      let tab = event.type == .keyDown && event.keyCode == 48
      // Other keys type or act without moving focus.
      if let self, tab || event.type != .keyDown, self.visible != tab { self.visible = tab }
      return event
    }
  }
}

private struct TipLabel: View {
  let text: String
  var body: some View {
    Text(text).font(Typeface.text(11.5)).foregroundStyle(Palette.onBrand)
      .multilineTextAlignment(.leading).frame(maxWidth: 280, alignment: .leading)
      .fixedSize(horizontal: false, vertical: true)
      .padding(.horizontal, 9).padding(.vertical, 5)
      .background(RoundedRectangle(cornerRadius: 6).fill(Palette.brand))
  }
}

// A check that draws itself when it replaces another state on screen. The
// first render, and Reduce Motion, show it already drawn.
struct DrawnCheck: View {
  var size: CGFloat = 11
  var weight: CGFloat = 1.7
  var color = Palette.ink
  @State private var progress: CGFloat
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  init(size: CGFloat = 11, weight: CGFloat = 1.7, color: Color = Palette.ink, draws: Bool) {
    self.size = size
    self.weight = weight
    self.color = color
    _progress = State(initialValue: draws ? 0 : 1)
  }

  var body: some View {
    Tick().trim(from: 0, to: progress)
      .stroke(color, style: StrokeStyle(lineWidth: weight, lineCap: .round, lineJoin: .round))
      .frame(width: size, height: size)
      .onAppear {
        guard progress < 1 else { return }
        if reduceMotion { progress = 1 } else { withAnimation(Motion.ease.delay(0.06)) { progress = 1 } }
      }
  }

  private struct Tick: Shape {
    func path(in rect: CGRect) -> Path {
      var p = Path()
      p.move(to: CGPoint(x: rect.minX + rect.width * 0.1, y: rect.minY + rect.height * 0.53))
      p.addLine(to: CGPoint(x: rect.minX + rect.width * 0.39, y: rect.minY + rect.height * 0.8))
      p.addLine(to: CGPoint(x: rect.minX + rect.width * 0.92, y: rect.minY + rect.height * 0.2))
      return p
    }
  }
}

// A card that opens beside its content while the pointer rests there, and
// stays while the pointer moves onto it. A click still toggles it.
private struct HoverCard<Card: View>: ViewModifier {
  @Binding var shown: Bool
  @ViewBuilder let card: () -> Card
  @State private var overAnchor = false
  @State private var overCard = false
  func body(content: Content) -> some View {
    content
      .onHover { overAnchor = $0 }
      .task(id: overAnchor || overCard) {
        let over = overAnchor || overCard
        try? await Task.sleep(for: .milliseconds(over ? 350 : 250))
        if !Task.isCancelled { shown = over }
      }
      .popover(isPresented: $shown, arrowEdge: .trailing) { card().onHover { overCard = $0 } }
  }
}

extension View {
  func hoverCard<Card: View>(isPresented: Binding<Bool>, @ViewBuilder card: @escaping () -> Card) -> some View {
    modifier(HoverCard(shown: isPresented, card: card))
  }
}

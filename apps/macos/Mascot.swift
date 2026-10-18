import AppKit
import SwiftUI

// The nuthatch from the canvas ("chick", 64x64), with board 23's motion:
// hovering tilts its head; clicking makes it hop, flap three times, wag its
// tail, blink and drop seeds in the brand color. On the new task screen it listens while the
// request is typed and takes off when it is sent (board 41). While waiting for a usage reset it swings
// gently on its branch. Reduce Motion keeps it still.
struct Mascot: View {
  var size: CGFloat = 96
  var swinging = false
  // Changes with each keystroke in a nearby field: the bird cocks its head to
  // listen and settles once typing pauses.
  var listening = 0
  // Each increase sends the bird off: it hops, flaps and lifts away.
  var launches = 0
  @State private var cocked = false
  @State private var lifted = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var taps = 0
  @State private var hovering = false

  struct Pose {
    var hop: CGFloat = 0
    var wing: Double = 0
    var tail: Double = 0
    var blink: Double = 0
    var seeds: CGFloat = 0
  }

  var body: some View {
    if swinging {
      Swing(bird: Mascot(size: size, listening: listening, launches: launches)).frame(width: size, height: size)
    } else {
      figure
    }
  }

  private var figure: some View {
    KeyframeAnimator(initialValue: Pose(), trigger: taps) { pose in
      Canvas { context, canvas in
        let s = canvas.width / 64
        context.scaleBy(x: s, y: s)
        draw(&context, pose)
      }
      .frame(width: size, height: size)
      .overlay { seeds(pose.seeds) }
      .offset(y: -size * 0.1 * pose.hop)
    } keyframes: { _ in
      KeyframeTrack(\.hop) {
        SpringKeyframe(1, duration: 0.2, spring: .init(response: 0.22, dampingRatio: 0.45))
        SpringKeyframe(0, duration: 0.32, spring: .init(response: 0.3, dampingRatio: 0.6))
      }
      KeyframeTrack(\.wing) {
        CubicKeyframe(-28, duration: 0.06)
        CubicKeyframe(0, duration: 0.06)
        CubicKeyframe(-28, duration: 0.06)
        CubicKeyframe(0, duration: 0.06)
        CubicKeyframe(-28, duration: 0.06)
        CubicKeyframe(0, duration: 0.06)
      }
      KeyframeTrack(\.tail) {
        CubicKeyframe(10, duration: 0.1)
        CubicKeyframe(-8, duration: 0.12)
        CubicKeyframe(0, duration: 0.12)
      }
      KeyframeTrack(\.blink) {
        LinearKeyframe(1, duration: 0.02)
        LinearKeyframe(1, duration: 0.12)
        LinearKeyframe(0, duration: 0.02)
      }
      KeyframeTrack(\.seeds) {
        LinearKeyframe(0, duration: 0.12)
        CubicKeyframe(1, duration: 0.6)
        LinearKeyframe(0, duration: 0.01)
      }
    }
    .rotationEffect(.degrees(hovering && !reduceMotion ? -6 : 0), anchor: .bottom)
    .rotationEffect(.degrees(cocked && !reduceMotion ? 8 : 0), anchor: .bottom)
    .animation(Motion.spring, value: cocked)
    .offset(y: lifted ? -size * 0.7 : 0)
    .opacity(lifted ? 0 : 1)
    .animation(.easeOut(duration: Motion.standard), value: hovering)
    .contentShape(Rectangle())
    .onHover { hovering = $0 }
    .onTapGesture { if !reduceMotion { taps += 1 } }
    .onChange(of: listening) { _, _ in cocked = true }
    .task(id: listening) {
      try? await Task.sleep(for: .milliseconds(700))
      cocked = false
    }
    .onChange(of: launches) { _, _ in
      guard !reduceMotion else { return }
      taps += 1
      withAnimation(.easeIn(duration: 0.3).delay(0.12)) { lifted = true }
    }
    .accessibilityLabel("Sitta nuthatch")
  }

  // Swings the bird 5° each way about its top edge, easing over 1.4 s. Core
  // Animation turns its own view, so a repeating SwiftUI animation does not
  // recompute the window on every frame (docs/limitations.md).
  private struct Swing: NSViewRepresentable {
    let bird: Mascot
    func makeNSView(context: Context) -> SwingView { SwingView(bird) }
    func updateNSView(_ view: SwingView, context: Context) { view.host.rootView = bird }

    final class SwingView: NSView {
      let host: NSHostingView<Mascot>
      private var swungSize = CGSize.zero

      init(_ bird: Mascot) {
        host = NSHostingView(rootView: bird)
        super.init(frame: .zero)
        wantsLayer = true
        host.sizingOptions = []
        host.autoresizingMask = [.width, .height]
        addSubview(host)
        // The card can wait for hours, so a Reduce Motion change stops it at once.
        NSWorkspace.shared.notificationCenter.addObserver(
          self, selector: #selector(swing), name: NSWorkspace.accessibilityDisplayOptionsDidChangeNotification,
          object: nil)
      }
      required init?(coder: NSCoder) { fatalError() }

      override func layout() {
        super.layout()
        if host.frame.size != swungSize { swing() }
      }
      // Core Animation drops a layer's animations when it leaves a window.
      override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        swing()
      }
      @objc private func swing() {
        guard let layer = host.layer else { return }
        layer.removeAnimation(forKey: "swing")
        swungSize = host.frame.size
        guard window != nil, !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion else { return }
        // AppKit anchors the layer at its bottom left, so each angle turns it about the top center.
        let top = CGPoint(
          x: swungSize.width * (0.5 - layer.anchorPoint.x), y: swungSize.height * (1 - layer.anchorPoint.y))
        func tilt(_ degrees: CGFloat) -> CATransform3D {
          let moved = CATransform3DMakeTranslation(top.x, top.y, 0)
          return CATransform3DTranslate(CATransform3DRotate(moved, degrees * .pi / 180, 0, 0, 1), -top.x, -top.y, 0)
        }
        // Counterclockwise first, as the swing did in SwiftUI.
        let swing = CABasicAnimation(keyPath: "transform")
        swing.fromValue = tilt(5)
        swing.toValue = tilt(-5)
        swing.duration = 1.4
        swing.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
        swing.autoreverses = true
        swing.repeatCount = .infinity
        layer.add(swing, forKey: "swing")
      }
    }
  }

  // Three seeds in the brand color that fall from the beak and fade.
  private func seeds(_ t: CGFloat) -> some View {
    ZStack {
      ForEach(0..<3, id: \.self) { i in
        Circle().fill(Palette.brand).overlay(Circle().strokeBorder(.black, lineWidth: 0.8))
          .frame(width: size * 0.06, height: size * 0.06)
          .offset(
            x: -size * (0.42 + 0.08 * CGFloat(i)) * (0.6 + 0.4 * t),
            y: size * (0.05 + 0.35 * t * t) + size * 0.04 * CGFloat(i - 1))
          .opacity(t > 0 && t < 1 ? Double(1 - t) : 0)
      }
    }
    .allowsHitTesting(false)
  }

  private func draw(_ c: inout GraphicsContext, _ pose: Pose) {
    let ink = Color(red: 0x1A / 255, green: 0x1C / 255, blue: 0x20 / 255)
    let slate = Color(red: 0x5C / 255, green: 0x66 / 255, blue: 0x76 / 255)
    let belly = Color(red: 0xE5 / 255, green: 0x9A / 255, blue: 0x63 / 255)
    let cheek = Color(red: 0xF6 / 255, green: 0xA9 / 255, blue: 0xA1 / 255)
    func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x, y: y) }

    var tail = Path()
    tail.addLines([p(50, 37), p(61, 42), p(50, 46)])
    tail.closeSubpath()
    let wag = CGAffineTransform(translationX: 50, y: 41).rotated(by: pose.tail * .pi / 180)
      .translatedBy(x: -50, y: -41)
    tail = tail.applying(wag)
    c.fill(tail, with: .color(slate))
    c.stroke(tail, with: .color(ink), style: StrokeStyle(lineWidth: 2, lineJoin: .round))

    let body = Path(ellipseIn: CGRect(x: 10, y: 12, width: 44, height: 44))
    c.fill(body, with: .color(.white))
    c.drawLayer { layer in
      layer.clip(to: body)
      var cap = Path()
      cap.move(to: p(0, 0))
      cap.addLine(to: p(64, 0))
      cap.addLine(to: p(64, 29))
      cap.addCurve(to: p(0, 29.5), control1: p(46, 20), control2: p(24, 20))
      cap.closeSubpath()
      layer.fill(cap, with: .color(slate))
      var stripe = Path()
      stripe.move(to: p(9, 31.5))
      stripe.addCurve(to: p(40, 31), control1: p(18, 30), control2: p(27, 29.8))
      layer.stroke(stripe, with: .color(ink), style: StrokeStyle(lineWidth: 3, lineCap: .round))
      var chest = Path()
      chest.move(to: p(38, 50))
      chest.addCurve(to: p(52, 45), control1: p(43, 52), control2: p(49, 50))
      chest.addLine(to: p(52, 57))
      chest.addLine(to: p(36, 57))
      chest.closeSubpath()
      layer.fill(chest, with: .color(belly))
    }
    c.stroke(body, with: .color(ink), lineWidth: 2.4)

    var wing = Path()
    wing.move(to: p(37, 38))
    wing.addCurve(to: p(49, 43), control1: p(42, 36.5), control2: p(47, 38.5))
    wing.addCurve(to: p(37, 38), control1: p(44.5, 45.5), control2: p(40, 44.5))
    // The wing flaps from its shoulder at the front edge.
    let flap = CGAffineTransform(translationX: 37, y: 38).rotated(by: pose.wing * .pi / 180)
      .translatedBy(x: -37, y: -38)
    wing = wing.applying(flap)
    c.fill(wing, with: .color(slate))
    c.stroke(wing, with: .color(ink), style: StrokeStyle(lineWidth: 1.6, lineJoin: .round))

    c.fill(Path(ellipseIn: CGRect(x: 18.5, y: 38.6, width: 8, height: 4.8)), with: .color(cheek))
    if pose.blink > 0.5 {
      var lid = Path()
      lid.move(to: p(17.4, 32.4))
      lid.addLine(to: p(25.6, 32.4))
      c.stroke(lid, with: .color(ink), style: StrokeStyle(lineWidth: 2, lineCap: .round))
    } else {
      c.fill(Path(ellipseIn: CGRect(x: 16.9, y: 27.4, width: 9.2, height: 9.2)), with: .color(ink))
      c.fill(Path(ellipseIn: CGRect(x: 21.4, y: 28.5, width: 3.4, height: 3.4)), with: .color(.white))
      c.fill(Path(ellipseIn: CGRect(x: 19.5, y: 33, width: 1.6, height: 1.6)), with: .color(.white))
    }

    var beak = Path()
    beak.addLines([p(11.8, 31.6), p(3, 34.2), p(11.9, 36.6)])
    beak.closeSubpath()
    c.fill(beak, with: .color(ink))
    c.stroke(beak, with: .color(ink), style: StrokeStyle(lineWidth: 1.2, lineJoin: .round))

    var feet = Path()
    feet.move(to: p(27, 55.5))
    feet.addLine(to: p(26.2, 59.5))
    feet.move(to: p(37, 55.5))
    feet.addLine(to: p(37.6, 59.5))
    c.stroke(feet, with: .color(ink), style: StrokeStyle(lineWidth: 2.4, lineCap: .round))
  }
}

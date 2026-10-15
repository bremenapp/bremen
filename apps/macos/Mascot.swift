import SwiftUI

// The nuthatch from the canvas ("chick", 64×64). Clicking makes it hop and
// blink; Reduce Motion keeps it still.
struct Mascot: View {
  var size: CGFloat = 96
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var hop = false
  @State private var blink = false

  var body: some View {
    Canvas { context, canvas in
      let s = canvas.width / 64
      context.scaleBy(x: s, y: s)
      draw(&context)
    }
    .frame(width: size, height: size)
    .offset(y: hop ? -size * 0.08 : 0)
    .contentShape(Rectangle())
    .onTapGesture {
      guard !reduceMotion else { return }
      withAnimation(.spring(response: 0.22, dampingFraction: 0.45)) { hop = true }
      blink = true
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.18) {
        withAnimation(.spring(response: 0.3, dampingFraction: 0.6)) { hop = false }
      }
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.14) { blink = false }
    }
    .accessibilityLabel("Sitta 동고비")
  }

  private func draw(_ c: inout GraphicsContext) {
    let ink = Color(red: 0x1A / 255, green: 0x1C / 255, blue: 0x20 / 255)
    let slate = Color(red: 0x5C / 255, green: 0x66 / 255, blue: 0x76 / 255)
    let belly = Color(red: 0xE5 / 255, green: 0x9A / 255, blue: 0x63 / 255)
    let cheek = Color(red: 0xF6 / 255, green: 0xA9 / 255, blue: 0xA1 / 255)
    func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x, y: y) }

    var tail = Path()
    tail.addLines([p(50, 37), p(61, 42), p(50, 46)])
    tail.closeSubpath()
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
    c.fill(wing, with: .color(slate))
    c.stroke(wing, with: .color(ink), style: StrokeStyle(lineWidth: 1.6, lineJoin: .round))

    c.fill(Path(ellipseIn: CGRect(x: 18.5, y: 38.6, width: 8, height: 4.8)), with: .color(cheek))
    if blink {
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

import SwiftUI

// Role marks are ink outlines distinguished by shape, never by color. Paths are
// the canvas symbols in their 16×16 coordinate space.
struct RoleMarkShape: Shape {
  let symbol: RoleSymbol

  func path(in rect: CGRect) -> Path {
    var p = Path()
    func pt(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x, y: y) }
    func circle(_ x: CGFloat, _ y: CGFloat, _ r: CGFloat) {
      p.addEllipse(in: CGRect(x: x - r, y: y - r, width: r * 2, height: r * 2))
    }
    func line(_ points: CGPoint...) { p.addLines(points) }
    switch symbol {
    case .compass:
      circle(8, 8, 6.3)
    case .magnifyingGlass:
      circle(7, 7, 4.4)
      line(pt(10.3, 10.3), pt(13.8, 13.8))
    case .layers:
      line(pt(8, 1.8), pt(13.8, 4.8), pt(8, 7.8), pt(2.2, 4.8), pt(8, 1.8))
      line(pt(2.2, 8), pt(8, 11), pt(13.8, 8))
      line(pt(2.2, 11.2), pt(8, 14.2), pt(13.8, 11.2))
    case .nodes:
      circle(3.8, 4, 1.8)
      circle(12.2, 4, 1.8)
      circle(8, 12.2, 1.8)
      line(pt(5.6, 4), pt(10.4, 4))
      line(pt(4.7, 5.6), pt(7.1, 10.5))
      line(pt(11.3, 5.6), pt(8.9, 10.5))
    case .code:
      line(pt(5.3, 4.6), pt(1.9, 8), pt(5.3, 11.4))
      line(pt(10.7, 4.6), pt(14.1, 8), pt(10.7, 11.4))
      line(pt(9.2, 3), pt(6.8, 13))
    case .shieldCheck:
      p.move(to: pt(8, 1.7))
      p.addLine(to: pt(13.2, 3.7))
      p.addLine(to: pt(13.2, 7.8))
      p.addCurve(to: pt(8, 14.2), control1: pt(13.2, 10.8), control2: pt(10.9, 13))
      p.addCurve(to: pt(2.8, 7.8), control1: pt(5.1, 13), control2: pt(2.8, 10.8))
      p.addLine(to: pt(2.8, 3.7))
      p.closeSubpath()
      line(pt(5.6, 8.1), pt(7.3, 9.8), pt(10.5, 6.4))
    case .cursor:
      line(pt(3.6, 2.2), pt(3.6, 12.6), pt(6.3, 10.1), pt(8.3, 14.3),
        pt(10.2, 13.4), pt(8.2, 9.3), pt(11.9, 9.3))
      p.closeSubpath()
    case .sparkles:
      p.move(to: pt(8, 1.6))
      p.addCurve(to: pt(14.4, 8), control1: pt(8.5, 5), control2: pt(11, 7.5))
      p.addCurve(to: pt(8, 14.4), control1: pt(11, 8.5), control2: pt(8.5, 11))
      p.addCurve(to: pt(1.6, 8), control1: pt(7.5, 11), control2: pt(5, 8.5))
      p.addCurve(to: pt(8, 1.6), control1: pt(5, 7.5), control2: pt(7.5, 5))
      p.closeSubpath()
    case .pen:
      line(pt(3, 13), pt(3.9, 9.6), pt(10.6, 2.9), pt(13.1, 5.4), pt(6.4, 12.1))
      p.closeSubpath()
      line(pt(9.2, 4.3), pt(11.7, 6.8))
    case .brush:
      // A handle running down to a full brush tip, drawn like the pen.
      line(pt(13.6, 2.4), pt(8.6, 7.4))
      p.move(to: pt(9.4, 8.8))
      p.addCurve(to: pt(2.4, 13.6), control1: pt(9.6, 11.8), control2: pt(6.2, 13.6))
      p.addCurve(to: pt(7.2, 6.6), control1: pt(2.4, 13.6), control2: pt(3.4, 8.6))
      p.closeSubpath()
    case .eye:
      p.move(to: pt(1.5, 8))
      p.addCurve(to: pt(8, 3.6), control1: pt(1.5, 8), control2: pt(3.9, 3.6))
      p.addCurve(to: pt(14.5, 8), control1: pt(12.1, 3.6), control2: pt(14.5, 8))
      p.addCurve(to: pt(8, 12.4), control1: pt(14.5, 8), control2: pt(12.1, 12.4))
      p.addCurve(to: pt(1.5, 8), control1: pt(3.9, 12.4), control2: pt(1.5, 8))
      p.closeSubpath()
      circle(8, 8, 2)
    case .flask:
      line(pt(6, 2), pt(10, 2))
      p.move(to: pt(6.8, 2))
      p.addLine(to: pt(6.8, 6.2))
      p.addLine(to: pt(3, 12.6))
      p.addCurve(to: pt(4.1, 14.5), control1: pt(2.5, 13.5), control2: pt(3.1, 14.5))
      p.addLine(to: pt(11.9, 14.5))
      p.addCurve(to: pt(13, 12.6), control1: pt(12.9, 14.5), control2: pt(13.5, 13.5))
      p.addLine(to: pt(9.2, 6.2))
      p.addLine(to: pt(9.2, 2))
      line(pt(4.8, 10), pt(11.2, 10))
    case .book:
      p.move(to: pt(2.5, 3.5))
      p.addCurve(to: pt(8, 4.3), control1: pt(4.5, 2.7), control2: pt(6.3, 2.9))
      p.addCurve(to: pt(13.5, 3.5), control1: pt(9.7, 2.9), control2: pt(11.5, 2.7))
      p.addLine(to: pt(13.5, 12.5))
      p.addCurve(to: pt(8, 13.3), control1: pt(11.5, 11.7), control2: pt(9.7, 11.9))
      p.addCurve(to: pt(2.5, 12.5), control1: pt(6.3, 11.9), control2: pt(4.5, 11.7))
      p.closeSubpath()
      line(pt(8, 4.3), pt(8, 13.3))
    case .bug:
      p.addRoundedRect(in: CGRect(x: 5, y: 5, width: 6, height: 8), cornerSize: CGSize(width: 3, height: 3))
      p.move(to: pt(6.5, 5))
      p.addArc(
        center: pt(8, 5), radius: 1.5, startAngle: .degrees(180), endAngle: .degrees(360),
        clockwise: false)
      line(pt(2.5, 8.5), pt(5, 8.5))
      line(pt(11, 8.5), pt(13.5, 8.5))
      line(pt(3, 5.5), pt(5, 7))
      line(pt(13, 5.5), pt(11, 7))
      line(pt(3, 12), pt(5, 11))
      line(pt(13, 12), pt(11, 11))
    }
    return p.applying(
      CGAffineTransform(translationX: rect.minX, y: rect.minY)
        .scaledBy(x: rect.width / 16, y: rect.height / 16))
  }
}

// The compass needle is the only filled part of a role mark.
private struct CompassNeedle: Shape {
  func path(in rect: CGRect) -> Path {
    var p = Path()
    p.addLines([
      CGPoint(x: 10.7, y: 5.3), CGPoint(x: 9.1, y: 9.1), CGPoint(x: 5.3, y: 10.7),
      CGPoint(x: 6.9, y: 6.9),
    ])
    p.closeSubpath()
    return p.applying(
      CGAffineTransform(translationX: rect.minX, y: rect.minY)
        .scaledBy(x: rect.width / 16, y: rect.height / 16))
  }
}

struct RoleMark: View {
  let symbol: RoleSymbol
  var size: CGFloat = 14
  var weight: CGFloat = 1.6
  var color: Color = Palette.ink

  var body: some View {
    ZStack {
      RoleMarkShape(symbol: symbol)
        .stroke(
          color,
          style: StrokeStyle(lineWidth: weight * size / 16, lineCap: .round, lineJoin: .round))
      if symbol == .compass { CompassNeedle().fill(color) }
    }
    .frame(width: size, height: size)
    .accessibilityHidden(true)
  }
}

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

// A role's mark on its tile, as every screen shows a role: the object people link
// to the job in two inks on a 16 grid. The Lead is the B on ink. A symbol without
// a two-ink drawing shows its outline.
struct RoleTile: View {
  let symbol: RoleSymbol
  var size: CGFloat = 28
  // Inside the island the tile is dark in both appearances.
  var solid = false
  @Environment(\.colorScheme) private var scheme

  var body: some View {
    ZStack {
      RoundedRectangle(cornerRadius: radius).fill(background)
      if symbol == .compass {
        ProductMark().fill(solid ? Color.white : dark ? Palette.brassFill : Palette.brass).frame(width: size * 0.7, height: size * 0.7)
      } else if drawn {
        Canvas { context, canvas in
          context.scaleBy(x: canvas.width / 16, y: canvas.height / 16)
          draw(&context)
        }
        .frame(width: size, height: size)
      } else {
        RoleMark(symbol: symbol, size: size * 0.64, color: first)
      }
      if !solid && !dark {
        RoundedRectangle(cornerRadius: radius).strokeBorder(Palette.ink.opacity(0.13), lineWidth: 1)
      }
    }
    .frame(width: size, height: size)
    .accessibilityHidden(true)
  }

  private var radius: CGFloat { size >= 28 ? 7 : size >= 22 ? 6 : 5 }
  private var dark: Bool { solid || scheme == .dark }
  // Product decision: in conversations and lists, marks are not solid ink. Role
  // marks draw in quiet gray with 1.1–1.8pt strokes, and the Lead mark is a brass
  // B on a soft tile with the same edge as role tiles. The island stays dark.
  private var background: Color {
    if solid { return symbol == .compass ? Palette.brass : Palette.Island.tile }
    if symbol == .compass { return Palette.soft }
    return dark ? Palette.soft : Palette.card
  }
  private var first: Color { solid ? .white : Palette.quiet }
  // The light ink of a two-ink mark.
  private var second: Color { solid ? Color.white.opacity(0.42) : Palette.tileInk }
  private var drawn: Bool {
    switch symbol {
    case .sparkles, .flask, .book, .layers, .pen, .nodes, .code, .magnifyingGlass: true
    default: false
    }
  }

  private func draw(_ c: inout GraphicsContext) {
    let a = GraphicsContext.Shading.color(first), b = GraphicsContext.Shading.color(second)
    let cut = GraphicsContext.Shading.color(background)
    func pt(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x, y: y) }
    func poly(_ points: CGPoint..., closed: Bool = false) -> Path {
      var p = Path()
      p.addLines(points)
      if closed { p.closeSubpath() }
      return p
    }
    func round(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ r: CGFloat) -> Path {
      Path(roundedRect: CGRect(x: x, y: y, width: w, height: h), cornerRadius: r)
    }
    func dot(_ x: CGFloat, _ y: CGFloat, _ r: CGFloat) -> Path {
      Path(ellipseIn: CGRect(x: x - r, y: y - r, width: r * 2, height: r * 2))
    }
    func line(_ width: CGFloat) -> StrokeStyle { StrokeStyle(lineWidth: width, lineCap: .round, lineJoin: .round) }
    switch symbol {
    case .sparkles:  // Quick: a bolt.
      c.fill(poly(pt(9.6, 1.4), pt(3.4, 9.2), pt(7.5, 9.2), pt(6.4, 14.6), pt(12.6, 6.8), pt(8.5, 6.8), closed: true), with: a)
    case .layers:  // Product: a flag.
      c.fill(round(3.4, 2.4, 1.5, 11.2, 0.75), with: b)
      c.fill(poly(pt(4.9, 3), pt(12.3, 3), pt(10.4, 5.9), pt(12.3, 8.8), pt(4.9, 8.8), closed: true), with: a)
    case .pen:  // Design: a nib.
      c.fill(round(5, 1.8, 6, 2.3, 0.7), with: b)
      c.fill(poly(pt(5.2, 5), pt(10.8, 5), pt(12.2, 9), pt(8, 14.2), pt(3.8, 9), closed: true), with: a)
      c.fill(dot(8, 8.7, 1.05), with: cut)
      c.fill(round(7.6, 9.6, 0.8, 3.4, 0.4), with: cut)
    case .nodes:
      c.stroke(poly(pt(5.4, 4.8), pt(10.6, 7.3)), with: b, lineWidth: 1.1)
      c.stroke(poly(pt(10.6, 8.7), pt(5.4, 11.2)), with: b, lineWidth: 1.1)
      c.fill(dot(3.8, 4, 2), with: a)
      c.fill(dot(12.2, 8, 2), with: a)
      c.fill(dot(3.8, 12, 2), with: b)
    case .code:
      c.stroke(poly(pt(5.4, 4.4), pt(1.9, 8), pt(5.4, 11.6)), with: a, style: line(1.3))
      c.stroke(poly(pt(10.6, 4.4), pt(14.1, 8), pt(10.6, 11.6)), with: a, style: line(1.3))
      c.stroke(poly(pt(9.1, 3.2), pt(6.9, 12.8)), with: b, style: line(1.2))
    case .magnifyingGlass:
      c.stroke(dot(6.9, 6.9, 3.7), with: a, lineWidth: 1.4)
      c.stroke(poly(pt(9.7, 9.7), pt(13, 13)), with: b, style: line(1.8))
    case .flask, .book:  // Research.
      var glass = Path()
      glass.move(to: pt(6.7, 3.1))
      glass.addLine(to: pt(9.3, 3.1))
      glass.addLine(to: pt(9.3, 6.5))
      glass.addLine(to: pt(12.7, 12.2))
      glass.addQuadCurve(to: pt(11.6, 14.2), control: pt(13.3, 14.2))
      glass.addLine(to: pt(4.4, 14.2))
      glass.addQuadCurve(to: pt(3.3, 12.2), control: pt(2.7, 14.2))
      glass.addLine(to: pt(6.7, 6.5))
      glass.closeSubpath()
      c.fill(round(5.8, 1.8, 4.4, 1.3, 0.65), with: b)
      c.fill(glass, with: b)
      var liquid = Path()
      liquid.move(to: pt(4.9, 10))
      liquid.addLine(to: pt(11.1, 10))
      liquid.addLine(to: pt(12.7, 12.2))
      liquid.addQuadCurve(to: pt(11.6, 14.2), control: pt(13.3, 14.2))
      liquid.addLine(to: pt(4.4, 14.2))
      liquid.addQuadCurve(to: pt(3.3, 12.2), control: pt(2.7, 14.2))
      liquid.closeSubpath()
      c.fill(liquid, with: a)
    default: break
    }
  }
}

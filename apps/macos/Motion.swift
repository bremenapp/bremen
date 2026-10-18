import SwiftUI

enum Motion {
  static let quick = 0.12
  static let standard = 0.2
  static let slow = 0.32
  static let ease = Animation.timingCurve(0.2, 0.8, 0.2, 1, duration: standard)
  static let spring = Animation.spring(response: 0.32, dampingFraction: 0.72)
}

// Things that move from one place to another keep one identity across the
// window: the review pill becomes the panel's selected tab, a chosen option or
// a queued message becomes the reply in the thread. Both ends carry the same
// flight id; the move animates only when the change runs in an animation. A
// view that is not an end right now keeps a unique id instead of dropping the
// effect, so its identity, and with it any transition, stays put.
private struct FlightsKey: EnvironmentKey {
  static let defaultValue: Namespace.ID? = nil
}
extension EnvironmentValues {
  var flights: Namespace.ID? {
    get { self[FlightsKey.self] }
    set { self[FlightsKey.self] = newValue }
  }
}

extension View {
  func flight(_ id: String) -> some View { modifier(Flight(id: id)) }
}

private struct Flight: ViewModifier {
  let id: String
  @Environment(\.flights) private var space
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  func body(content: Content) -> some View {
    if let space, !reduceMotion {
      content.matchedGeometryEffect(id: id, in: space)
    } else {
      content
    }
  }
}

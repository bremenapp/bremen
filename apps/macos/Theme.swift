import AppKit
import SwiftUI

// Design tokens from the canvas (direction A, "signal"; Bremen ink and brass).
// The dark appearance is neutral graphite. Colors resolve per appearance.
// Status marks differ by shape first: an arc turns while work moves, an amber
// dot waits for the user, a red triangle marks a problem, and nothing shows
// when there is nothing to look at. Ink marks actions, never a status. Provider
// colors appear only beside model names and usage meters.
nonisolated enum Palette {
  // The window's frame under the sheets, the sidebar on it, and quiet fills.
  static let paper = dynamic(light: 0xF6F6F7, dark: 0x141517)
  static let sheet = dynamic(light: 0xFFFFFF, dark: 0x1D1E21)
  static let black = dynamic(light: 0x000000, dark: 0xEDEDEE)
  static let ink = dynamic(light: 0x22252A, dark: 0xC9CBCF)
  static let fog = dynamic(light: 0x6B7079, dark: 0x93969C)
  static let rule = dynamic(light: 0xECEDEF, dark: 0x2D2F33)
  // Below fog: facts about the conversation rather than its content.
  static let faint = dynamic(light: 0x9AA0A8, dark: 0x6E7178)
  static let soft = dynamic(light: 0xF1F2F4, dark: 0x252629)
  static let selection = dynamic(light: 0xE7E8EB, dark: 0x303236)
  static let red = dynamic(light: 0xC8321A, dark: 0xE8503A)
  static let added = dynamic(light: 0x2F9E5B, dark: 0x52C985)
  // GitHub's merged purple, for a merged pull request only.
  static let merged = dynamic(light: 0x8250DF, dark: 0xA371F7)
  static let meter = rgb(0x5C5C5C)

  // Ink for primary actions, recommendations and the cap booster, so color is
  // left to status. Its text is white, or the paper tone in the dark appearance.
  static let brand = dynamic(light: 0x22252A, dark: 0xEDEDEE)
  static let onBrand = dynamic(light: 0xFFFFFF, dark: 0x141517)

  // Bremen's brass, from the statue's donkey legs rubbed gold by visitors. Only
  // the mark, the role at work, what Bremen recommends, and No cap use it, so it
  // stays an accent.
  // Text on brass is ink in both appearances.
  static let brass = dynamic(light: 0xB8842F, dark: 0xD9B26A)
  static let brassFill = dynamic(light: 0xE2BC6E, dark: 0xD9B26A)
  static let onBrass = rgb(0x1B1E23)

  // The user's turn. Amber stays apart from red and the provider colors for
  // every kind of color blindness (the Status marks board); on a white sheet it
  // needs its darker edge. It is always a dot, and brass never is, so the two
  // stay apart by shape where their hues meet.
  enum Turn {
    static let fill = Palette.dynamic(light: 0xFFC400, dark: 0xFFCC00)
    static let edge = Palette.dynamic(light: 0xA87F00, dark: 0xFFCC00)
  }

  // The lead trunk and role branches.
  static let trunk = dynamic(light: 0x22252A, dark: 0xC6C8CC)
  static let branch = dynamic(light: 0xC9CDD3, dark: 0x45474C)

  // Code highlighting, clear of the status, provider and brass hues.
  static let codeKeyword = dynamic(light: 0x3F5378, dark: 0xA9B8D8)
  static let codeString = dynamic(light: 0x4F7A73, dark: 0x8FBDB4)
  static let codeNumber = dynamic(light: 0x7A4F7E, dark: 0xC9A2CC)
  static let codeComment = dynamic(light: 0x9AA0A8, dark: 0x6E7178)

  // Check output: a quiet gray panel in the light appearance, a terminal block in the dark.
  static let checkBackground = dynamic(light: 0xF4F5F7, dark: 0x111214)
  static let checkEdge = dynamic(light: 0xE6E8EB, dark: 0x303236)
  static let checkText = dynamic(light: 0x22252A, dark: 0xC8CCD2)
  static let checkCommand = dynamic(light: 0x000000, dark: 0xF2F3F5)
  static let checkMuted = dynamic(light: 0x6B7079, dark: 0x8C929C)
  static let checkFailure = dynamic(light: 0xC8321A, dark: 0xFF8B7E)
  static let checkFailureEdge = dynamic(light: 0xC8321A, dark: 0xFF6B5B)

  // Brand keys come from the host. A new brand needs no UI provider-list change.
  private static let providerPalettes: [String: [Color]] = [
    "anthropic": [rgb(0xD97757)],
    "openai": [rgb(0x6F62CD)],
    "google": [rgb(0x4285F4), rgb(0xEA4335), rgb(0xFBBC04), rgb(0x34A853)],
  ]
  @MainActor static func providerColors(_ id: String) -> [Color] {
    providerPalettes[ProviderDirectory.info(id)?.brand_key ?? ""] ?? [fog]
  }
  @MainActor static func provider(_ id: String) -> Color { providerColors(id)[0] }

  // Black at a different strength per appearance, for shadows.
  static func shade(light: Double, dark: Double) -> Color {
    Color(
      nsColor: NSColor(name: nil) { appearance in
        .black.withAlphaComponent(appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light)
      })
  }
  private static func rgb(_ hex: UInt32) -> Color {
    Color(nsColor: color(hex))
  }
  private static func dynamic(light: UInt32, dark: UInt32) -> Color {
    Color(
      nsColor: NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? color(dark) : color(light)
      })
  }
  private static func color(_ hex: UInt32) -> NSColor {
    NSColor(
      srgbRed: CGFloat((hex >> 16) & 0xFF) / 255, green: CGFloat((hex >> 8) & 0xFF) / 255,
      blue: CGFloat(hex & 0xFF) / 255, alpha: 1)
  }
}

// Every font goes through these tokens. The app bundles Geist and Geist Mono for
// Latin text and Pretendard for Hangul (apps/macos/Fonts, OFL; registered by
// ATSApplicationFontsPath). Hangul cascades to Pretendard inside either face.
// Numbers are tabular, as on the canvas. Without the bundled fonts (tests,
// harnesses) the system faces stand in.
enum Typeface {
  static func text(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
    font("Geist", size, weight) ?? .system(size: size, weight: weight).monospacedDigit()
  }
  // Paths, commands and numbers only, never Korean prose.
  static func mono(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
    font("Geist Mono", size, weight) ?? .system(size: size, weight: weight, design: .monospaced)
  }

  // Views ask for fonts on every render; resolving a descriptor each time is wasted work.
  private final class Cache: @unchecked Sendable {
    private let lock = NSLock()
    private var fonts: [String: Font?] = [:]
    func font(_ key: String, _ make: () -> Font?) -> Font? {
      lock.lock()
      defer { lock.unlock() }
      if let hit = fonts[key] { return hit }
      let made = make()
      fonts[key] = made
      return made
    }
  }
  private static let cache = Cache()

  private static func font(_ family: String, _ size: CGFloat, _ weight: Font.Weight) -> Font? {
    cache.font("\(family)|\(size)|\(weight.nsWeight.rawValue)") { resolve(family, size, weight) }
  }
  // The same faces for AppKit text, such as the light that passes over working lines.
  static func nsText(_ size: CGFloat, _ weight: Font.Weight = .regular) -> NSFont {
    nsFont("Geist", size, weight) ?? .systemFont(ofSize: size, weight: weight.nsWeight)
  }
  static func nsMono(_ size: CGFloat, _ weight: Font.Weight = .regular) -> NSFont {
    nsFont("Geist Mono", size, weight) ?? .monospacedSystemFont(ofSize: size, weight: weight.nsWeight)
  }
  private static func resolve(_ family: String, _ size: CGFloat, _ weight: Font.Weight) -> Font? {
    nsFont(family, size, weight).map(Font.init)
  }
  private static func nsFont(_ family: String, _ size: CGFloat, _ weight: Font.Weight) -> NSFont? {
    let traits = [NSFontDescriptor.TraitKey.weight: weight.nsWeight.rawValue]
    // The cascade needs the same weight, or Hangul stays regular in bold text.
    let hangul = NSFontDescriptor(fontAttributes: [.family: "Pretendard Variable", .traits: traits])
    let descriptor = NSFontDescriptor(fontAttributes: [
      .family: family,
      .traits: traits,
      .cascadeList: [hangul],
      .featureSettings: [[
        NSFontDescriptor.FeatureKey.typeIdentifier: kNumberSpacingType,
        NSFontDescriptor.FeatureKey.selectorIdentifier: kMonospacedNumbersSelector,
      ]],
    ])
    guard let font = NSFont(descriptor: descriptor, size: size), font.familyName == family else {
      return nil
    }
    return font
  }
}

extension Font.Weight {
  fileprivate var nsWeight: NSFont.Weight {
    switch self {
    case .ultraLight: .ultraLight
    case .thin: .thin
    case .light: .light
    case .medium: .medium
    case .semibold: .semibold
    case .bold: .bold
    case .heavy: .heavy
    case .black: .black
    default: .regular
    }
  }
}

// Depth: the window is paper, each screen is a sheet laid on it, cards sit on
// the sheet and floating controls rise above it. Every level pairs a tight
// contact shadow with a soft ambient one, both falling downward. The dark sheet swallows
// shadows, so in the dark appearance they deepen and the sheet's hairline
// carries the edge.
enum Elevation {
  case card, sheet, floating, modal

  // The paper margin around a sheet and the gap between two sheets.
  nonisolated static let margin: CGFloat = 8
  static let radius: CGFloat = 12

  fileprivate typealias Layer = (light: Double, dark: Double, radius: CGFloat, y: CGFloat)
  fileprivate var layers: (contact: Layer, ambient: Layer) {
    switch self {
    case .card: ((0.05, 0.4, 1, 1), (0.06, 0.3, 6, 3))
    case .sheet: ((0.06, 0.5, 1, 0.5), (0.06, 0.4, 12, 3))
    case .floating: ((0.06, 0.5, 1, 1), (0.1, 0.45, 16, 8))
    case .modal: ((0.08, 0.6, 1, 1), (0.18, 0.55, 24, 14))
    }
  }
}

extension View {
  // Put this on a background shape, not on content: on content every glyph
  // casts its own shadow and redraws with it.
  func elevation(_ level: Elevation) -> some View {
    let (contact, ambient) = level.layers
    return shadow(color: Palette.shade(light: contact.light, dark: contact.dark), radius: contact.radius, y: contact.y)
      .shadow(color: Palette.shade(light: ambient.light, dark: ambient.dark), radius: ambient.radius, y: ambient.y)
  }
}

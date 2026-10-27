// swift-tools-version: 6.2
import PackageDescription

// The Swift app links the Rust core as a static library. Build it first with
// `cargo build -p app-desktop` (add `--release` for `swift build -c release`);
// scripts/build-macos.sh and scripts/test-macos.sh do both steps. SwiftPM does
// not track the library as a link input, so after a Rust-only change a bare
// `swift build` keeps the old link; the scripts first remove executables older
// than the library.
let rustTarget = "\(Context.packageDirectory)/target"

let package = Package(
  name: "DesktopUI",
  platforms: [.macOS(.v26)],
  targets: [
    // C declarations of the Rust bridge; the module map links libapp_desktop.
    .systemLibrary(name: "CDesktopHost", path: "apps/macos/Bridge"),
    // Screens, models and app lifecycle. A library so the test executables can
    // `@testable import` it; DesktopApp adds only the entry point.
    .target(
      name: "DesktopUI",
      dependencies: ["CDesktopHost"],
      path: "apps/macos",
      exclude: ["App", "AppIcon.icns", "Bridge", "Fonts", "Info.plist", "tests"],
      swiftSettings: [.defaultIsolation(MainActor.self)],
      linkerSettings: [
        .unsafeFlags(["-L", "\(rustTarget)/debug"], .when(configuration: .debug)),
        .unsafeFlags(["-L", "\(rustTarget)/release"], .when(configuration: .release)),
        .linkedLibrary("iconv"),
        .linkedFramework("AppKit"),
        .linkedFramework("SwiftUI"),
        .linkedFramework("Quartz"),
        .linkedFramework("WebKit"),
        .unsafeFlags(["-Xlinker", "-dead_strip"]),
      ]),
    .executableTarget(name: "DesktopApp", dependencies: ["DesktopUI"], path: "apps/macos/App",
      swiftSettings: [.defaultIsolation(MainActor.self)]),
    // Native checks are plain executables that stop on the first failed
    // precondition; scripts/test-macos.sh runs them, and the Rust host test
    // runs NativeProtocolTests with its fixture file.
    .target(name: "NativeFixtures", dependencies: ["DesktopUI"], path: "apps/macos/tests/Fixtures",
      swiftSettings: [.defaultIsolation(MainActor.self)]),
    .executableTarget(
      name: "ThreadTests", dependencies: ["DesktopUI", "NativeFixtures"], path: "apps/macos/tests/Thread",
      swiftSettings: [.defaultIsolation(MainActor.self)]),
    .executableTarget(
      name: "NativeProtocolTests", dependencies: ["DesktopUI", "NativeFixtures"],
      path: "apps/macos/tests/Protocol",
      swiftSettings: [.defaultIsolation(MainActor.self)]),
    .executableTarget(
      name: "AppModelTests", dependencies: ["DesktopUI", "NativeFixtures"], path: "apps/macos/tests/Model",
      swiftSettings: [.defaultIsolation(MainActor.self)]),
  ],
  swiftLanguageModes: [.v6]
)

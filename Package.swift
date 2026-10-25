// swift-tools-version: 6.0
import PackageDescription

// The Swift app links the Rust core as a static library. Build it first with
// `cargo build -p sitta-desktop` (add `--release` for `swift build -c release`);
// scripts/build-macos.sh and scripts/test-macos.sh do both steps. SwiftPM does
// not track the library as a link input, so after a Rust-only change a bare
// `swift build` keeps the old link; the scripts first remove executables older
// than the library.
let rustTarget = "\(Context.packageDirectory)/target"

let package = Package(
  name: "Sitta",
  platforms: [.macOS(.v14)],
  targets: [
    // C declarations of the Rust bridge; the module map links libsitta_desktop.
    .systemLibrary(name: "CSittaDesktop", path: "apps/macos/Bridge"),
    // Screens, models and app lifecycle. A library so the test executables can
    // `@testable import` it; SittaApp adds only the entry point.
    .target(
      name: "Sitta",
      dependencies: ["CSittaDesktop"],
      path: "apps/macos",
      exclude: ["App", "AppIcon.icns", "Bridge", "Fonts", "Info.plist", "tests"],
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
    .executableTarget(name: "SittaApp", dependencies: ["Sitta"], path: "apps/macos/App"),
    // Native checks are plain executables that stop on the first failed
    // precondition; scripts/test-macos.sh runs them, and the Rust host test
    // runs NativeProtocolTests with its fixture file.
    .target(name: "NativeFixtures", dependencies: ["Sitta"], path: "apps/macos/tests/Fixtures", resources: [.copy("RecordedTask4.json")]),
    .executableTarget(
      name: "TimelineTests", dependencies: ["Sitta", "NativeFixtures"], path: "apps/macos/tests/Timeline"),
    .executableTarget(
      name: "TrunkTests", dependencies: ["Sitta", "NativeFixtures"], path: "apps/macos/tests/Trunk"),
    .executableTarget(
      name: "NativeProtocolTests", dependencies: ["Sitta", "NativeFixtures"],
      path: "apps/macos/tests/Protocol"),
    .executableTarget(
      name: "AppModelTests", dependencies: ["Sitta", "NativeFixtures"], path: "apps/macos/tests/Model"),
  ],
  swiftLanguageModes: [.v6]
)

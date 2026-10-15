import AppKit
import SwiftUI

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate {
  let model = AppModel()
  private var window: NSWindow?
  private var terminating = false

  func applicationDidFinishLaunching(_ notification: Notification) {
    installMenus()
    showWindow()
    model.open()
  }
  func applicationDidBecomeActive(_ notification: Notification) {
    model.checkCLIUpdates(force: false)
  }
  @objc func showWindow() {
    if let window {
      window.makeKeyAndOrderFront(nil)
      NSApp.activate(ignoringOtherApps: true)
      return
    }
    let window = NSWindow(
      contentRect: NSRect(x: 0, y: 0, width: 1280, height: 800),
      styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
      backing: .buffered, defer: false
    )
    window.title = "Sitta"
    // The sidebar runs under the traffic lights, as in the canvas.
    window.titlebarAppearsTransparent = true
    window.titleVisibility = .hidden
    window.minSize = NSSize(width: 820, height: 620)
    window.isReleasedWhenClosed = false
    window.delegate = self
    window.contentView = NSHostingView(rootView: WorkspaceView(model: model))
    window.center()
    window.makeKeyAndOrderFront(nil)
    self.window = window
    model.shown()
    NSApp.activate(ignoringOtherApps: true)
  }
  @objc func showSettings() { SettingsWindowController.shared.show(model) }
  func windowWillClose(_ notification: Notification) {
    model.detached()
    window = nil
  }
  func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }
  func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool
  {
    if !flag && !terminating { showWindow() }
    return true
  }
  func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
    guard !terminating else { return .terminateLater }
    terminating = true
    model.shutdown { [weak self] success in
      guard let self else { return }
      if success {
        sender.reply(toApplicationShouldTerminate: true)
      } else {
        self.terminating = false
        sender.reply(toApplicationShouldTerminate: false)
        self.showWindow()
        let alert = NSAlert()
        alert.messageText = "종료 상태를 모두 저장하지 못했습니다"
        alert.informativeText =
          (self.model.error ?? "") + "\n종료가 완료되지 않았습니다. 원인을 해결한 뒤 Sitta 종료를 다시 선택하세요."
        alert.addButton(withTitle: "확인")
        alert.runModal()
      }
    }
    return .terminateLater
  }
  private func installMenus() {
    let bar = NSMenu()
    let appMenu = NSMenu()
    let settings = NSMenuItem(title: "설정…", action: #selector(showSettings), keyEquivalent: ",")
    settings.target = self
    appMenu.addItem(settings)
    appMenu.addItem(.separator())
    appMenu.addItem(
      withTitle: "Sitta 종료", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
    let appItem = NSMenuItem()
    appItem.submenu = appMenu
    bar.addItem(appItem)
    let file = NSMenu(title: "파일")
    let reopen = NSMenuItem(title: "작업 창 열기", action: #selector(showWindow), keyEquivalent: "0")
    reopen.target = self
    file.addItem(reopen)
    file.addItem(
      withTitle: "창 닫기", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
    let fileItem = NSMenuItem(title: "파일", action: nil, keyEquivalent: "")
    fileItem.submenu = file
    bar.addItem(fileItem)
    let edit = NSMenu(title: "편집")
    for (title, selector, key) in [
      ("실행 취소", "undo:", "z"), ("잘라내기", "cut:", "x"), ("복사", "copy:", "c"), ("붙여넣기", "paste:", "v"),
      ("전체 선택", "selectAll:", "a"),
    ] {
      edit.addItem(withTitle: title, action: Selector(selector), keyEquivalent: key)
    }
    let editItem = NSMenuItem(title: "편집", action: nil, keyEquivalent: "")
    editItem.submenu = edit
    bar.addItem(editItem)
    NSApp.mainMenu = bar
  }
}

@main
struct SittaApplication {
  @MainActor static func main() {
    let app = NSApplication.shared
    let delegate = AppDelegate()
    app.delegate = delegate
    app.setActivationPolicy(.regular)
    app.run()
    withExtendedLifetime(delegate) {}
  }
}

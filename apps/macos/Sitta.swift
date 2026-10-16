import AppKit
import Combine
import SwiftUI

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate, NSMenuItemValidation {
  let model = AppModel()
  let modal = ModalCenter()
  let commands = WorkspaceCommands()
  private var window: NSWindow?
  private var terminating = false
  // The user chose to stop running work in the quit dialog.
  private var quitConfirmed = false
  private var badge: AnyCancellable?
  private var appearance: NSKeyValueObservation?
  private var closeNoticeShown: Bool {
    get { UserDefaults.standard.bool(forKey: "closeNoticeShown") }
    set { UserDefaults.standard.set(newValue, forKey: "closeNoticeShown") }
  }

  func applicationDidFinishLaunching(_ notification: Notification) {
    installMenus()
    showWindow()
    model.open()
    // The Dock badge counts tasks waiting for the user (canvas board 12).
    badge = model.$home.sink { home in
      let count = home?.response_needed ?? 0
      NSApp.dockTile.badgeLabel = count > 0 ? String(count) : nil
    }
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
    let content = NSHostingView(
      rootView: WorkspaceView(model: model, modal: modal, commands: commands))
    // The window owns its bounds; the workspace adapts its panes to that width.
    content.sizingOptions = []
    window.contentView = content
    appearance = window.observe(\.effectiveAppearance) { window, _ in
      // AppKit lays out the title bar again when its appearance changes.
      DispatchQueue.main.async { Toolbar.placeLights(window) }
    }
    window.center()
    window.makeKeyAndOrderFront(nil)
    Toolbar.placeLights(window)
    self.window = window
    model.shown()
    NSApp.activate(ignoringOtherApps: true)
  }
  @objc func newTask() {
    showWindow()
    commands.newTask.send()
  }
  @objc func searchTasks() {
    showWindow()
    commands.search.send()
  }
  // The sidebar item names what it will do; the workspace saves the choice.
  func validateMenuItem(_ item: NSMenuItem) -> Bool {
    if item.action == #selector(toggleSidebar) {
      item.title = UserDefaults.standard.bool(forKey: "sidebarHidden") ? "사이드바 펼치기" : "사이드바 접기"
    }
    return true
  }
  @objc func toggleSidebar() {
    showWindow()
    commands.toggleSidebar.send()
  }
  @objc func showSettings() { SettingsWindowController.shared.show(model) }
  // The first close says once that work keeps going without the window.
  func windowShouldClose(_ sender: NSWindow) -> Bool {
    guard !closeNoticeShown else { return true }
    modal.present {
      DialogCard(
        title: "창을 닫아도 작업은 계속돼요",
        message: "실행 중인 작업은 창 없이 이어 가요. Dock의 Sitta를 누르면 다시 열리고, 끝내려면 Sitta 종료(⌘Q)를 고르세요."
      ) {
        Button("창 닫기") {
          self.closeNoticeShown = true
          self.modal.dismiss()
          sender.close()
        }
        .buttonStyle(DialogButton(kind: .primary)).keyboardShortcut(.defaultAction)
      }
    }
    return false
  }
  // AppKit puts the traffic lights back after a resize or full screen.
  func windowDidResize(_ notification: Notification) {
    if let window = notification.object as? NSWindow { Toolbar.placeLights(window) }
  }
  func windowDidExitFullScreen(_ notification: Notification) {
    if let window = notification.object as? NSWindow { Toolbar.placeLights(window) }
  }
  func windowWillUseStandardFrame(_ window: NSWindow, defaultFrame newFrame: NSRect) -> NSRect {
    window.screen?.visibleFrame ?? newFrame
  }
  func windowWillClose(_ notification: Notification) {
    model.detached()
    appearance = nil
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
    // Quitting stops running work, so ask first (canvas board 13). Closing the
    // window does not stop anything.
    let active = model.taskRows.filter { [.running, .stopping, .waiting].contains($0.status?.kind) }.count
    if active > 0 && !quitConfirmed {
      showWindow()
      modal.present {
        DialogCard(
          title: "실행 중인 작업 \(active)개를 멈추고 종료할까요?",
          message: "창만 닫으면 작업은 계속돼요. 종료하면 실행을 정리하고, 다음에 열 때 멈춘 지점부터 볼 수 있어요."
        ) {
          Button("취소") { self.modal.dismiss() }
            .buttonStyle(DialogButton(kind: .secondary)).keyboardShortcut(.cancelAction)
          Button("창만 닫기") {
            self.closeNoticeShown = true
            self.modal.dismiss()
            self.window?.close()
          }
          .buttonStyle(DialogButton(kind: .secondary))
          Button("멈추고 종료") {
            self.quitConfirmed = true
            self.modal.dismiss()
            NSApp.terminate(nil)
          }
          .buttonStyle(DialogButton(kind: .primary)).keyboardShortcut(.defaultAction)
        }
      }
      return .terminateCancel
    }
    terminating = true
    model.shutdown { [weak self] success in
      guard let self else { return }
      if success {
        sender.reply(toApplicationShouldTerminate: true)
      } else {
        self.terminating = false
        self.quitConfirmed = false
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
    for (title, action, key) in [
      ("새 작업", #selector(newTask), "n"), ("작업 검색", #selector(searchTasks), "k"),
    ] {
      let item = NSMenuItem(title: title, action: action, keyEquivalent: key)
      item.target = self
      file.addItem(item)
    }
    file.addItem(.separator())
    let reopen = NSMenuItem(title: "작업 창 열기", action: #selector(showWindow), keyEquivalent: "0")
    reopen.target = self
    file.addItem(reopen)
    file.addItem(
      withTitle: "창 닫기", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
    let fileItem = NSMenuItem(title: "파일", action: nil, keyEquivalent: "")
    fileItem.submenu = file
    bar.addItem(fileItem)
    let view = NSMenu(title: "보기")
    let sidebar = NSMenuItem(title: "사이드바 접기", action: #selector(toggleSidebar), keyEquivalent: "\\")
    sidebar.target = self
    view.addItem(sidebar)
    let viewItem = NSMenuItem(title: "보기", action: nil, keyEquivalent: "")
    viewItem.submenu = view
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
    bar.addItem(viewItem)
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

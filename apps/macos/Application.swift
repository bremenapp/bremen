import AppKit
import Observation
import IOKit.pwr_mgt
import SwiftUI

final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate, NSMenuItemValidation {
  let model = AppModel()
  // The web screens, when switched on; the page then owns screen state and the
  // native model stays closed. Created at launch so the page is ready to show.
  private(set) var web: WebShell?
  let modal = ModalCenter()
  let commands = WorkspaceCommands()
  private var window: NSWindow?
  private var terminating = false
  // The user chose to stop running work in the quit dialog.
  private var quitConfirmed = false
  private var quitDialog = false
  private let notifier = TaskNotifier()
  private var homeObservation: Task<Void, Never>?
  private var activity: NSObjectProtocol?
  private var appearance: NSKeyValueObservation?
  private var closeNoticeShown: Bool {
    get { UserDefaults.standard.bool(forKey: "closeNoticeShown") }
    set { UserDefaults.standard.set(newValue, forKey: "closeNoticeShown") }
  }

  func applicationDidFinishLaunching(_ notification: Notification) {
    // Product decision: text is antialiased without the system's extra weight, as drawn on the canvas.
    UserDefaults.standard.register(defaults: ["AppleFontSmoothing": 0])
    installMenus()
    if WebUI.enabled {
      let web = WebShell()
      web.closeWindow = { [weak self] in self?.window?.performClose(nil) }
      self.web = web
      // Show the window once the page drew, so it never opens blank.
      web.onReady { [weak self] in self?.showFirstWindow() }
      Task { [weak self] in
        try? await Task.sleep(for: .seconds(2))
        self?.showFirstWindow()
      }
      return
    }
    KeyboardFocus.shared.start()
    showWindow()
    model.open()
    notifier.start()
    notifier.open = { [weak self] task in
      guard let self else { return }
      self.model.openNotificationTask(task)
      self.showWindow()
    }
    // The Dock badge counts tasks waiting for the user, and a task that starts
    // waiting, finishes or fails posts a notification.
    observeHome()
  }
  private var firstWindowShown = false
  private func showFirstWindow() {
    guard !firstWindowShown else { return }
    firstWindowShown = true
    showWindow()
  }
  private func observeHome() {
    homeObservation = Task { [weak self, model] in
      let updates = Observations { [weak self] in
        let home = model.home
        let showing = home != nil && self?.window?.isVisible == true && self?.window?.isMiniaturized == false
          ? model.displayedTask : nil
        return (home, showing)
      }
      for await (home, showing) in updates {
        guard let self else { return }
        let working = (home?.active_tasks ?? 0) > 0
        if working && self.activity == nil {
          self.activity = ProcessInfo.processInfo.beginActivity(options: [.idleSystemSleepDisabled], reason: "Bremen tasks are running")
        } else if !working, let activity = self.activity {
          ProcessInfo.processInfo.endActivity(activity)
          self.activity = nil
        }
        let count = home?.response_needed ?? 0
        NSApp.dockTile.badgeLabel = count > 0 ? String(count) : nil
        if let home {
          self.notifier.observe(
            home.notification_tasks, preferences: home.notifications,
            showing: showing)
        }
      }
    }
  }
  func applicationDidBecomeActive(_ notification: Notification) {
    activityChanged(window?.isVisible == true && window?.isMiniaturized == false)
  }
  func applicationDidResignActive(_ notification: Notification) { activityChanged(false) }
  func windowDidMiniaturize(_ notification: Notification) { activityChanged(false) }
  func windowDidDeminiaturize(_ notification: Notification) { activityChanged(NSApp.isActive) }
  private func activityChanged(_ active: Bool) {
    if let web {
      web.visibility(visible: window?.isVisible == true && window?.isMiniaturized == false, active: active)
    } else {
      model.activityChanged(active)
    }
  }

  func applicationWillTerminate(_ notification: Notification) {
    homeObservation?.cancel()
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
    window.title = "\(Product.name)"
    // The sidebar runs under the traffic lights, as in the canvas.
    window.titlebarAppearsTransparent = true
    window.titleVisibility = .hidden
    // Product decision: keep the sidebar and settings readable at 820 × 620 points or larger.
    window.minSize = NSSize(width: 820, height: 620)
    window.isReleasedWhenClosed = false
    window.delegate = self
    let content: NSView
    if let web {
      content = web.view
    } else {
      let hosting = NSHostingView(
        rootView: WorkspaceView(model: model, modal: modal, commands: commands))
      // The window owns its bounds; the workspace adapts its panes to that width.
      hosting.sizingOptions = []
      content = hosting
    }
    // A hosting view used directly as contentView resets the window's minimum size,
    // even with sizingOptions disabled. A native container preserves the window's bounds.
    let container = NSView(frame: window.contentView!.bounds)
    content.frame = container.bounds
    content.autoresizingMask = [.width, .height]
    container.addSubview(content)
    window.contentView = container
    appearance = window.observe(\.effectiveAppearance) { window, _ in
      // AppKit lays out the title bar again when its appearance changes.
      Task { @MainActor in Toolbar.placeLights(window) }
    }
    window.center()
    window.makeKeyAndOrderFront(nil)
    Toolbar.placeLights(window)
    self.window = window
    if let web {
      web.visibility(visible: true, active: NSApp.isActive)
      window.makeFirstResponder(web.view)
    } else {
      model.shown()
    }
    NSApp.activate(ignoringOtherApps: true)
  }
  // Edit > Paste and ⌘V: the message box takes copied files and pictures as
  // attachments, and everything else pastes where the cursor is.
  @objc func pasteOrAttach(_ sender: Any?) {
    if PasteAttachments.take(NSApp.keyWindow?.firstResponder) { return }
    NSApp.sendAction(#selector(NSText.paste(_:)), to: nil, from: sender)
  }
  // Paste is on only where something can take it.
  func validateMenuItem(_ item: NSMenuItem) -> Bool {
    guard item.action == #selector(pasteOrAttach(_:)) else { return true }
    return NSApp.target(forAction: #selector(NSText.paste(_:))) != nil
  }

  @objc func newTask() {
    showWindow()
    if let web { return web.event("command", "newTask") }
    commands.newTask.send()
  }
  @objc func togglePane() {
    showWindow()
    if let web { return web.event("command", "togglePane") }
    commands.togglePane.send()
  }
  @objc func showSettings() {
    showWindow()
    if let web { return web.event("command", "openSettings") }
    commands.openSettings.send()
  }
  // The first close says once that work keeps going without the window.
  func windowShouldClose(_ sender: NSWindow) -> Bool {
    guard !closeNoticeShown else { return true }
    if let web {
      Task {
        let choice = await web.dialog(
          title: "Tasks keep running after the window closes",
          message: "Running tasks continue without a window. Click \(Product.name) in the Dock to reopen it, or choose Quit \(Product.name) (⌘Q) to end them.",
          buttons: [.init(id: "close", label: "Close Window", kind: .primary, role: .default)])
        guard choice == "close" else { return }
        self.closeNoticeShown = true
        sender.close()
      }
      return false
    }
    modal.present {
      DialogCard(
        title: "Tasks keep running after the window closes",
        message: "Running tasks continue without a window. Click \(Product.name) in the Dock to reopen it, or choose Quit \(Product.name) (⌘Q) to end them."
      ) {
        Button("Close Window") {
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
    if let web {
      // The page stays loaded for the next window; it only learns it is hidden.
      web.visibility(visible: false, active: NSApp.isActive)
      web.view.removeFromSuperview()
    } else {
      model.detached()
    }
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
    guard !quitDialog else { return .terminateCancel }
    guard !terminating else { return .terminateLater }
    terminating = true
    if quitConfirmed || (web?.closing ?? model.closing) {
      finishQuit(sender)
    } else {
      let check = web.map { $0.checkShutdown } ?? model.checkShutdown
      check { [weak self] result in
        guard let self else { return }
        switch result {
        case .failure(let failure):
          self.terminating = false
          sender.reply(toApplicationShouldTerminate: false)
          self.showQuitError("Couldn't check running work", failure.message)
        case .success(let state):
          if state.needsConfirmation {
            self.terminating = false
            sender.reply(toApplicationShouldTerminate: false)
            self.confirmQuit(state)
          } else { self.finishQuit(sender) }
        }
      }
    }
    return .terminateLater
  }
  private func confirmQuit(_ state: ShutdownStatus) {
    quitDialog = true
    showWindow()
    if let web {
      Task {
        let choice = await web.dialog(
          title: state.running_tasks > 0
            ? "Stop \(state.running_tasks) running tasks and quit?" : "Stop active work and quit?",
          message: "Quitting stops running tasks, task creation and account connection. Closing the window keeps them running.",
          buttons: [
            .init(id: "cancel", label: "Cancel", kind: .secondary, role: .cancel),
            .init(id: "close", label: "Close Window Only", kind: .secondary),
            .init(id: "quit", label: "Stop and Quit", kind: .primary, role: .default),
          ])
        self.quitDialog = false
        switch choice {
        case "quit":
          self.quitConfirmed = true
          NSApp.terminate(nil)
        case "close":
          web.cancelShutdownCheck()
          self.closeNoticeShown = true
          self.window?.close()
        default: web.cancelShutdownCheck()
        }
      }
      return
    }
    modal.present(onDismiss: { [weak self] in
      guard let self else { return }
      self.quitDialog = false
      if !self.quitConfirmed { self.model.cancelShutdownCheck() }
    }) {
      DialogCard(
        title: state.running_tasks > 0
          ? "Stop \(state.running_tasks) running tasks and quit?" : "Stop active work and quit?",
        message: "Quitting stops running tasks, task creation and account connection. Closing the window keeps them running."
      ) {
        Button("Cancel") {
          self.modal.dismiss()
        }
        .buttonStyle(DialogButton(kind: .secondary)).keyboardShortcut(.cancelAction)
        Button("Close Window Only") {
          self.closeNoticeShown = true
          self.modal.dismiss()
          self.window?.close()
        }
        .buttonStyle(DialogButton(kind: .secondary))
        Button("Stop and Quit") {
          self.quitConfirmed = true
          self.modal.dismiss()
          NSApp.terminate(nil)
        }
        .buttonStyle(DialogButton(kind: .primary)).keyboardShortcut(.defaultAction)
      }
    }
  }
  private func finishQuit(_ sender: NSApplication) {
    let shutdown = web.map { $0.shutdown } ?? model.shutdown
    shutdown { [weak self] success in
      guard let self else { return }
      if success {
        sender.reply(toApplicationShouldTerminate: true)
      } else {
        self.terminating = false
        self.quitConfirmed = false
        sender.reply(toApplicationShouldTerminate: false)
        self.showQuitError("Couldn't save the full stop state",
          ((self.web?.error ?? self.model.error) ?? "") + "\n\(Product.name) didn't quit. Fix the cause, then choose Quit \(Product.name) again.")
      }
    }
  }
  private func showQuitError(_ title: String, _ detail: String) {
    showWindow()
    let alert = NSAlert()
    alert.messageText = title
    alert.informativeText = detail
    alert.addButton(withTitle: "OK")
    alert.runModal()
  }
  private func installMenus() {
    let bar = NSMenu()
    // The standard macOS app menu: About, Settings, Services, Hide and Quit.
    let appMenu = NSMenu()
    appMenu.addItem(
      withTitle: "About \(Product.name)", action: #selector(NSApplication.orderFrontStandardAboutPanel(_:)), keyEquivalent: "")
    appMenu.addItem(.separator())
    let settings = NSMenuItem(title: "Settings…", action: #selector(showSettings), keyEquivalent: ",")
    settings.target = self
    appMenu.addItem(settings)
    appMenu.addItem(.separator())
    let services = NSMenuItem(title: "Services", action: nil, keyEquivalent: "")
    services.submenu = NSMenu(title: "Services")
    NSApp.servicesMenu = services.submenu
    appMenu.addItem(services)
    appMenu.addItem(.separator())
    appMenu.addItem(withTitle: "Hide \(Product.name)", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
    let others = appMenu.addItem(
      withTitle: "Hide Others", action: #selector(NSApplication.hideOtherApplications(_:)), keyEquivalent: "h")
    others.keyEquivalentModifierMask = [.command, .option]
    appMenu.addItem(withTitle: "Show All", action: #selector(NSApplication.unhideAllApplications(_:)), keyEquivalent: "")
    appMenu.addItem(.separator())
    appMenu.addItem(
      withTitle: "Quit \(Product.name)", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
    let appItem = NSMenuItem()
    appItem.submenu = appMenu
    bar.addItem(appItem)
    let file = NSMenu(title: "File")
    for (title, action, key) in [
      ("New Task", #selector(newTask), "n"),
    ] {
      let item = NSMenuItem(title: title, action: action, keyEquivalent: key)
      item.target = self
      file.addItem(item)
    }
    file.addItem(.separator())
    let reopen = NSMenuItem(title: "Open Task Window", action: #selector(showWindow), keyEquivalent: "0")
    reopen.target = self
    file.addItem(reopen)
    file.addItem(
      withTitle: "Close Window", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
    let fileItem = NSMenuItem(title: "File", action: nil, keyEquivalent: "")
    fileItem.submenu = file
    bar.addItem(fileItem)
    let view = NSMenu(title: "View")
    let pane = NSMenuItem(title: "Right Panel", action: #selector(togglePane), keyEquivalent: "0")
    pane.keyEquivalentModifierMask = [.command, .option]
    pane.target = self
    view.addItem(pane)
    let viewItem = NSMenuItem(title: "View", action: nil, keyEquivalent: "")
    viewItem.submenu = view
    let edit = NSMenu(title: "Edit")
    edit.addItem(withTitle: "Undo", action: Selector(("undo:")), keyEquivalent: "z")
    let redo = edit.addItem(withTitle: "Redo", action: Selector(("redo:")), keyEquivalent: "z")
    redo.keyEquivalentModifierMask = [.command, .shift]
    edit.addItem(.separator())
    for (title, selector, key) in [
      ("Cut", "cut:", "x"), ("Copy", "copy:", "c"), ("Paste", "pasteOrAttach:", "v"), ("Select All", "selectAll:", "a"),
    ] {
      edit.addItem(withTitle: title, action: Selector(selector), keyEquivalent: key)
    }
    edit.addItem(.separator())
    let find = NSMenu(title: "Find")
    for (title, action, key, modifiers): (String, NSTextFinder.Action, String, NSEvent.ModifierFlags) in [
      ("Find…", .showFindInterface, "f", .command),
      ("Find Next", .nextMatch, "g", .command),
      ("Find Previous", .previousMatch, "g", [.command, .shift]),
      ("Use Selection for Find", .setSearchString, "e", .command),
    ] {
      let item = find.addItem(withTitle: title, action: #selector(NSTextView.performFindPanelAction(_:)), keyEquivalent: key)
      item.tag = action.rawValue
      item.keyEquivalentModifierMask = modifiers
    }
    let findItem = edit.addItem(withTitle: "Find", action: nil, keyEquivalent: "")
    findItem.submenu = find
    let editItem = NSMenuItem(title: "Edit", action: nil, keyEquivalent: "")
    editItem.submenu = edit
    bar.addItem(editItem)
    bar.addItem(viewItem)
    // macOS lists open windows here and keeps Minimize and Zoom on their usual keys.
    let windows = NSMenu(title: "Window")
    windows.addItem(withTitle: "Minimize", action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
    windows.addItem(withTitle: "Zoom", action: #selector(NSWindow.performZoom(_:)), keyEquivalent: "")
    windows.addItem(.separator())
    windows.addItem(withTitle: "Bring All to Front", action: #selector(NSApplication.arrangeInFront(_:)), keyEquivalent: "")
    let windowItem = NSMenuItem(title: "Window", action: nil, keyEquivalent: "")
    windowItem.submenu = windows
    bar.addItem(windowItem)
    NSApp.mainMenu = bar
    NSApp.windowsMenu = windows
  }
}

public struct Application {
  public static func main() {
    let app = NSApplication.shared
    let delegate = AppDelegate()
    app.delegate = delegate
    app.setActivationPolicy(.regular)
    app.run()
    withExtendedLifetime(delegate) {}
  }
}

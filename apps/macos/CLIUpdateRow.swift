import AppKit
import SwiftUI

// Shared by a saved account and a failed first connection. All decisions about
// versions, commands and active work come from the native host.
struct CLIUpdateRow: View {
  @ObservedObject var model: AppModel
  let recovery: CLIRecovery
  var health: CLIHealth? = nil
  @EnvironmentObject private var modal: ModalCenter

  private var progress: CLIUpdateProgress? {
    model.home?.cli_update.flatMap {
      $0.recovery.provider == recovery.provider && $0.recovery.account == recovery.account
        && $0.recovery.profile == recovery.profile && $0.recovery.executable == recovery.executable ? $0 : nil
    }
  }
  private var blocked: String? { model.home?.cli_updates_blocked?[recovery.provider] }
  private var status: String? {
    guard let health else { return nil }
    switch health.status {
    case .tested: return nil
    case .updateAvailable: return "An update is available."
    case .requiredCheckFailed: return "A required connection check failed."
    case .unverifiedVersion: return "This version has not been tested."
    case .missing: return "The CLI was not found."
    case .versionUnavailable: return "The CLI version could not be read."
    }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 7) {
      HStack(spacing: 10) {
        if let status { Text(status).font(Typeface.text(12)).foregroundStyle(Palette.fog) }
        if let version = health?.cli_version {
          Text(version).font(Typeface.mono(11)).foregroundStyle(Palette.fog)
        }
        Spacer()
        if progress?.running == true {
          Text(progress?.stage == .updating ? "Updating…" : "Reconnecting…")
            .font(Typeface.text(12)).foregroundStyle(Palette.fog)
          SoftButton(title: "Cancel") { model.cancelCLIUpdate() }.disabled(model.busy)
        } else {
          SoftButton(title: "Update and reconnect") {
            model.prepareCLIUpdate(recovery) { plan in
              modal.present {
                CLIUpdateConfirmation(model: model, plan: plan, close: modal.dismiss)
              }
            }
          }
          .disabled(model.busy || blocked != nil)
          .help(blocked ?? "Review the update command.")
        }
      }
      if let error = health?.required_error {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
      }
      if let progress {
        if !progress.output.isEmpty {
          ScrollView {
            Text(progress.output).font(Typeface.mono(11)).foregroundStyle(Palette.ink)
              .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
          }
          .frame(maxHeight: 140).padding(8)
          .background(RoundedRectangle(cornerRadius: 7).fill(Palette.soft))
        }
        HStack(spacing: 10) {
          if let code = progress.exit_code {
            Text("Exit code: \(code).").font(Typeface.mono(11)).foregroundStyle(Palette.fog)
          }
          if let signal = progress.termination_signal {
            Text("Stopped by signal \(signal).").font(Typeface.text(12)).foregroundStyle(Palette.fog)
          }
          if progress.output_truncated {
            Text("Showing the last 64 KiB.").font(Typeface.text(12)).foregroundStyle(Palette.fog)
          }
          if progress.stage == .connected || (!progress.running && model.home?.connection?.stage == .connected
            && model.home?.connection?.provider == recovery.provider && model.home?.connection?.account == recovery.account
            && model.home?.connection?.profile == recovery.profile && model.home?.connection?.executable == recovery.executable) {
            Text("Reconnected.").font(Typeface.text(12)).foregroundStyle(Palette.fog)
          }
        }
        if let error = progress.error, error != model.home?.connection?.error, error != health?.required_error {
          Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
        }
      }
      if health?.status == .missing || progress?.stage == .failed || progress?.stage == .cancelled || recovery.executable == nil {
        CLIInstallHelp(recovery: recovery)
        // An unfinished registration already has a profile-bound Sign in again
        // action on its account row; a default connection would lose that scope.
        if recovery.account != nil || recovery.profile == nil {
          SoftButton(title: "Check again") {
            model.beginConnection(recovery.provider, account: recovery.account, executable: recovery.executable)
          }.disabled(model.busy || blocked != nil)
        }
      }
    }
  }
}

struct CLIUpdateConfirmation: View {
  @ObservedObject var model: AppModel
  let plan: CLIUpdatePlan
  let close: () -> Void

  var body: some View {
    DialogCard(title: "Update and reconnect?", message: plan.recovery.command, extra: {
      VStack(alignment: .leading, spacing: 10) {
        if let path = plan.recovery.executable {
          Text(path).font(Typeface.mono(11)).foregroundStyle(Palette.ink).textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
        }
        if let reason = plan.blocked_reason {
          Text(reason).font(Typeface.text(12)).foregroundStyle(Palette.fog)
          CLIInstallHelp(recovery: plan.recovery)
        }
      }
    }) {
      Button("Cancel", action: close).buttonStyle(DialogButton(kind: .secondary)).keyboardShortcut(.cancelAction)
      Button("Update and reconnect") {
        close()
        model.confirmCLIUpdate(plan)
      }.buttonStyle(DialogButton(kind: .primary)).disabled(plan.blocked_reason != nil || model.busy)
    }
  }
}

private struct CLIInstallHelp: View {
  let recovery: CLIRecovery
  var body: some View {
    VStack(alignment: .leading, spacing: 6) {
      if let url = URL(string: recovery.installation_url) {
        Link("Open the official installation instructions", destination: url).font(Typeface.text(12))
      }
      Text(recovery.manual_install_command).font(Typeface.mono(11)).textSelection(.enabled)
        .fixedSize(horizontal: false, vertical: true)
      SoftButton(title: "Copy install command") {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(recovery.manual_install_command, forType: .string)
      }
    }
  }
}

import SwiftUI

// The trash (canvas board 17), opened from the storage row at the bottom of
// the sidebar. Rows carry only what the host reports: the request, when it was
// deleted, when it expires and whether cleanup is running.
struct TrashScreen: View {
  @ObservedObject var model: AppModel
  @State private var now = Date()

  private var rows: [TrashReply.Row] { model.trash?.tasks ?? [] }
  static let policy =
    "30일이 지나면 기록과 Sitta가 만든 작업 폴더를 정리해요. 원래 프로젝트 폴더와 올린 브랜치는 그대로예요. 복구해도 다시 실행하지 않아요."

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      ScreenBar {
        Text("휴지통").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
        if !rows.isEmpty {
          Text("\(rows.count)\(model.trash?.tasks.count == 50 ? "+" : "")").font(Typeface.text(12.5))
            .monospacedDigit().foregroundStyle(Palette.fog)
        }
        Image(systemName: "info.circle").font(.system(size: 11)).foregroundStyle(Palette.faint)
          .tip(Self.policy).accessibilityLabel(Self.policy)
      }
      content
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .background(Palette.sheet)
    .onAppear {
      now = Date()
      model.refreshTrash()
    }
  }

  private var content: some View {
    VStack(alignment: .leading, spacing: 0) {
      if model.trash == nil {
        WorkingDot().frame(maxWidth: .infinity, maxHeight: .infinity)
      } else if rows.isEmpty {
        empty
      } else {
        table
      }
      if let error = model.error {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .padding(.top, 8)
      }
    }
    .frame(maxWidth: 760, alignment: .leading)
    .padding(.horizontal, 32).padding(.top, 6).padding(.bottom, 20)
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
  }

  private var empty: some View {
    VStack(spacing: 10) {
      Mascot(size: 64)
      Text("휴지통이 비어 있어요").font(Typeface.text(13)).foregroundStyle(Palette.fog)
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity)
  }

  private var table: some View {
    ScrollView {
      VStack(spacing: 0) {
        HStack(spacing: 12) {
          Text("작업").frame(maxWidth: .infinity, alignment: .leading)
          Text("삭제한 날").frame(width: 96, alignment: .leading)
          Text("남은 기간").frame(width: 72, alignment: .trailing)
          Color.clear.frame(width: 64)
        }
        .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
        .padding(.horizontal, 8).frame(height: 30)
        .overlay(alignment: .bottom) { Rectangle().fill(Palette.rule).frame(height: 1) }
        .padding(.bottom, 4)
        ForEach(rows) { row in TrashRow(model: model, row: row, now: now) }
        if model.trash?.tasks.count == 50, let last = rows.last {
          SoftButton(title: "이전 작업 더 보기") { model.refreshTrash(before: last.task.id) }
            .padding(.top, 12)
        }
      }
    }
  }
}

private struct TrashRow: View {
  @ObservedObject var model: AppModel
  let row: TrashReply.Row
  let now: Date

  private var daysLeft: Int {
    let left = Double(row.expires_ms) / 1000 - now.timeIntervalSince1970
    return max(0, Int((left / 86_400).rounded(.up)))
  }
  private var expired: Bool { Double(row.expires_ms) / 1000 <= now.timeIntervalSince1970 }

  @State private var hover = false

  var body: some View {
    HStack(spacing: 12) {
      Text(row.task.request.split(separator: "\n").first.map(String.init) ?? row.task.request)
        .font(Typeface.text(13.5, .medium)).foregroundStyle(Palette.black).lineLimit(1)
        .frame(maxWidth: .infinity, alignment: .leading)
        .help(row.task.request)
      Text(Self.day.string(from: Date(timeIntervalSince1970: Double(row.deleted_ms) / 1000)))
        .font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
        .frame(width: 96, alignment: .leading)
      Group {
        if row.purging {
          Text("정리 중").foregroundStyle(Palette.fog)
        } else if expired {
          Text("곧 정리").foregroundStyle(Palette.red)
        } else {
          Text("\(daysLeft)일").foregroundStyle(daysLeft <= 7 ? Palette.red : Palette.ink)
        }
      }
      .font(Typeface.text(12.5)).monospacedDigit().frame(width: 72, alignment: .trailing)
      Button {
        model.restoreTask(row.task.id)
      } label: {
        Text("복구").font(Typeface.text(12.5, .medium)).foregroundStyle(hover ? Palette.black : Palette.fog)
          .padding(.horizontal, 10).frame(height: 28).contentShape(Rectangle())
      }
      .buttonStyle(.tactile(.ghost, radius: 7)).frame(width: 64, alignment: .trailing)
      .disabled(model.busy || model.closing || row.purging || expired)
      .opacity(row.purging || expired ? 0.4 : 1)
    }
    .padding(.horizontal, 8).frame(height: 40)
    .background(RoundedRectangle(cornerRadius: 8).fill(hover ? Palette.soft : .clear))
    .onHover { hover = $0 }
  }

  private static let day: DateFormatter = {
    let formatter = DateFormatter()
    formatter.locale = Locale(identifier: "ko_KR")
    formatter.dateFormat = "M월 d일"
    return formatter
  }()
}

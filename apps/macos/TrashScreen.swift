import SwiftUI

// The trash (canvas board 17), opened from the storage row at the bottom of
// the sidebar. Rows carry only what the host reports: the request, when it was
// deleted, when it expires and whether cleanup is running.
struct TrashScreen: View {
  @ObservedObject var model: AppModel
  @State private var now = Date()

  private var rows: [TrashReply.Row] { model.trash?.tasks ?? [] }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      ScreenBar {
        Text("휴지통").font(Typeface.text(13.5, .semibold)).foregroundStyle(Palette.black)
        if !rows.isEmpty {
          Text("\(rows.count)\(model.trash?.tasks.count == 50 ? "+" : "")").font(Typeface.mono(12))
            .foregroundStyle(Palette.fog)
        }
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
        Text("삭제한 날부터 30일 동안 복구할 수 있어요. 기간이 지나면 기록과 Sitta가 만든 작업 폴더를 정리해요. 원래 프로젝트 폴더와 GitHub에 올린 브랜치는 그대로예요. 복구해도 자동으로 다시 실행하지 않아요.")
          .font(Typeface.text(12)).foregroundStyle(Palette.fog)
          .frame(maxWidth: 560, alignment: .leading).fixedSize(horizontal: false, vertical: true)
          .padding(.bottom, 14)
        table
      }
      if let error = model.error {
        Text(error).font(Typeface.text(12)).foregroundStyle(Palette.red).textSelection(.enabled)
          .padding(.top, 8)
      }
    }
    .padding(.horizontal, 28).padding(.top, 6).padding(.bottom, 20)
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
          Text("삭제한 날").frame(width: 110, alignment: .leading)
          Text("남은 기간").frame(width: 80, alignment: .trailing)
          Color.clear.frame(width: 70)
        }
        .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
        .padding(.vertical, 8)
        Rectangle().fill(Palette.rule).frame(height: 1)
        ForEach(rows) { row in
          TrashRow(model: model, row: row, now: now)
          Rectangle().fill(Palette.rule).frame(height: 1)
        }
        if model.trash?.tasks.count == 50, let last = rows.last {
          Button {
            model.refreshTrash(before: last.task.id)
          } label: {
            Text("이전 작업 더 보기").font(Typeface.text(12, .medium)).foregroundStyle(Palette.black)
              .underline().padding(.vertical, 12)
          }
          .buttonStyle(.tactile)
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

  var body: some View {
    HStack(spacing: 12) {
      Text(row.task.request.split(separator: "\n").first.map(String.init) ?? row.task.request)
        .font(Typeface.text(13, .semibold)).foregroundStyle(Palette.black).lineLimit(1)
        .frame(maxWidth: .infinity, alignment: .leading)
        .help(row.task.request)
      Text(Self.day(row.deleted_ms)).font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
        .frame(width: 110, alignment: .leading)
      Group {
        if row.purging {
          Text("정리 중").foregroundStyle(Palette.fog)
        } else if expired {
          Text("곧 정리").foregroundStyle(Palette.red)
        } else {
          Text("\(daysLeft)일").foregroundStyle(daysLeft <= 7 ? Palette.red : Palette.ink)
        }
      }
      .font(Typeface.text(12.5)).frame(width: 80, alignment: .trailing)
      Button {
        model.restoreTask(row.task.id)
      } label: {
        Label("복구", systemImage: "arrow.uturn.backward").font(Typeface.text(12, .semibold))
          .foregroundStyle(Palette.black).padding(.horizontal, 10).frame(height: 28)
          .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
          .contentShape(Rectangle())
      }
      .buttonStyle(.tactile).frame(width: 70, alignment: .trailing)
      .disabled(model.busy || model.closing || row.purging || expired)
      .opacity(model.busy || row.purging || expired ? 0.4 : 1)
    }
    .padding(.vertical, 12)
  }

  private static func day(_ ms: Int64) -> String {
    let formatter = DateFormatter()
    formatter.locale = Locale(identifier: "ko_KR")
    formatter.dateFormat = "M월 d일"
    return formatter.string(from: Date(timeIntervalSince1970: Double(ms) / 1000))
  }
}

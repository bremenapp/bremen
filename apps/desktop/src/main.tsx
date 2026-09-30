import { StrictMode, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./style.css";

type Task = {
  id: number;
  prompt: string;
  workspace: string;
  status: string;
  provider: string;
  reason: string;
  unsafe_owner: boolean;
  run_id: number;
};
type Event = { id: number; run_id: number; kind: string; message: string };
type Usage = {
  provider: string;
  window: string;
  used_percent: number;
  max_percent: number;
  observed_ms: number;
  resets_ms: number;
};
type RunReport = {
  id: number;
  provider: string;
  source: string;
  started_ms: number;
  input_tokens: number | null;
  output_tokens: number | null;
  cost_usd_micros: number | null;
  switch_from: string;
  switch_reason: string;
  previous_run: number;
  previous_seq: number;
};
type Scenario =
  "complete" | "quota" | "quota_five_hour" | "unknown_stop" | "stale" | "api";
const statuses: Record<string, string> = {
  queued: "대기",
  running: "실행 중",
  stopping: "종료 확인 중",
  paused: "일시정지",
  completed: "완료",
  failed: "실패",
  interrupted: "중단됨",
};
const scenarios: [Scenario, string][] = [
  ["complete", "정상 완료"],
  ["quota", "주간 한도 도달 → 폴백"],
  ["quota_five_hour", "5시간 한도 도달 → 폴백"],
  ["unknown_stop", "종료 불명확 → 쓰기 차단"],
  ["stale", "오래된 사용량 → 배정 차단"],
  ["api", "유료 API → 배정 차단"],
];
function App() {
  const [tasks, setTasks] = useState<Task[]>([]);
  const [usage, setUsage] = useState<Usage[]>([]);
  const [selected, setSelected] = useState<number | null>(null);
  const [events, setEvents] = useState<Event[]>([]);
  const [report, setReport] = useState<{
    id: number;
    runs: RunReport[];
  } | null>(null);
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [prompt, setPrompt] = useState("중단 후 인계 확인");
  const [workspace, setWorkspace] = useState("demo");
  const [scenario, setScenario] = useState<Scenario>("quota");
  const [fallback, setFallback] = useState(true);
  const request = useRef(0);
  const native = isTauri();
  useEffect(() => {
    if (!native) return;
    let disposed = false;
    const refresh = async () => {
      const token = ++request.current;
      try {
        const [values, quotas] = await Promise.all([
          invoke<Task[]>("list_tasks"),
          invoke<Usage[]>("fixture_usage"),
        ]);
        if (!disposed && token === request.current) {
          setTasks(values);
          setUsage(quotas);
          setSelected((previous) => previous ?? values[0]?.id ?? null);
          setRevision((value) => value + 1);
        }
      } catch (e) {
        if (!disposed) setError(String(e));
      }
    };
    const registrations = Promise.all([
      listen("tasks-changed", () => {
        void refresh();
      }),
      listen<string>("shutdown-error", (event) => {
        if (!disposed) setError(event.payload);
      }),
    ]);
    void registrations
      .then(() => {
        if (!disposed) void refresh();
      })
      .catch((e) => {
        if (!disposed) setError(String(e));
      });
    return () => {
      disposed = true;
      void registrations.then((stops) => stops.forEach((stop) => stop()));
    };
  }, [native]);
  useEffect(() => {
    let disposed = false;
    setEvents([]);
    if (selected !== null && native) {
      void Promise.all([
        invoke<Event[]>("task_events", { id: selected }),
        invoke<RunReport[]>("task_report", { id: selected }),
      ])
        .then(([values, runs]) => {
          if (!disposed) {
            setEvents(values);
            setReport({ id: selected, runs });
          }
        })
        .catch((e) => {
          if (!disposed) setError(String(e));
        });
    }
    return () => {
      disposed = true;
    };
  }, [selected, revision, native]);
  const task = tasks.find((value) => value.id === selected);
  async function submit(event: React.FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError("");
    try {
      setSelected(
        await invoke<number>("submit_task", {
          request: { prompt, workspace, scenario, fallback },
        }),
      );
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }
  async function cancel() {
    if (!task) return;
    try {
      await invoke("cancel_task", { id: task.id });
    } catch (e) {
      setError(String(e));
    }
  }
  return (
    <div className="shell">
      <header>
        <strong>
          Sitta <span>실행 기반</span>
        </strong>
        <div>
          <span className="tag">모의 제공사 · 구독 사용 없음</span>
          <button
            onClick={() => {
              void invoke("reset_fixture_usage")
                .then(() => setError(""))
                .catch((e) => setError(String(e)));
            }}
            disabled={!native}
          >
            모의 한도 초기화
          </button>
          <button
            onClick={() => {
              void invoke("quit_app").catch((e) => setError(String(e)));
            }}
            disabled={!native}
          >
            앱 종료
          </button>
        </div>
      </header>
      <main>
        <aside>
          <form
            onSubmit={(event) => {
              void submit(event);
            }}
          >
            <label>
              작업 이름
              <input
                value={prompt}
                onChange={(e) => setPrompt(e.target.value)}
                maxLength={1000}
                required
              />
            </label>
            <label>
              작업 공간
              <input
                value={workspace}
                onChange={(e) => setWorkspace(e.target.value)}
                pattern="[A-Za-z0-9_-]+"
                maxLength={40}
                required
              />
            </label>
            <label>
              확인할 동작
              <select
                value={scenario}
                onChange={(e) => setScenario(e.target.value as Scenario)}
              >
                {scenarios.map(([value, label]) => (
                  <option value={value} key={value}>
                    {label}
                  </option>
                ))}
              </select>
            </label>
            <label className="check">
              <input
                type="checkbox"
                checked={fallback}
                onChange={(e) => setFallback(e.target.checked)}
              />{" "}
              모의 폴백 허용
            </label>
            <button
              className="primary"
              disabled={!native || busy}
              type="submit"
            >
              {busy ? "등록 중…" : "모의 작업 시작"}
            </button>
          </form>
          <div className="list-title">
            최근 작업 <span>{tasks.length}</span>
          </div>
          <nav aria-label="작업 목록">
            {tasks.map((value) => (
              <button
                className={value.id === selected ? "task selected" : "task"}
                onClick={() => setSelected(value.id)}
                key={value.id}
                aria-current={value.id === selected ? "true" : undefined}
              >
                <span>{value.prompt}</span>
                <small>
                  {statuses[value.status] ?? value.status} · {value.workspace}
                </small>
              </button>
            ))}
          </nav>
        </aside>
        <section className="detail">
          {error && (
            <div className="error" role="alert">
              {error}
              <button aria-label="오류 닫기" onClick={() => setError("")}>
                ×
              </button>
            </div>
          )}
          {!native && (
            <p className="notice">
              작업 실행과 저장은 데스크톱 앱에서 확인할 수 있습니다.
            </p>
          )}
          {native && (
            <section className="usage" aria-label="모의 계정 사용량">
              <div className="usage-heading">
                <strong>모의 계정 사용량</strong>
                <small>사용률 / 상한</small>
              </div>
              {usage.length === 0 ? (
                <p>사용량 확인 중</p>
              ) : (
                <table>
                  <thead>
                    <tr>
                      <th scope="col">공급자</th>
                      <th scope="col">5시간</th>
                      <th scope="col">주간</th>
                    </tr>
                  </thead>
                  <tbody>
                    {[...new Set(usage.map((value) => value.provider))].map(
                      (provider) => (
                        <tr key={provider}>
                          <th scope="row">{provider}</th>
                          {["5h", "weekly"].map((window) => {
                            const value = usage.find(
                              (item) =>
                                item.provider === provider &&
                                item.window === window,
                            );
                            if (!value || value.observed_ms === 0)
                              return <td key={window}>확인 불가</td>;
                            const reached =
                              value.used_percent >= value.max_percent;
                            return (
                              <td
                                key={window}
                                className={reached ? "quota-reached" : ""}
                              >
                                <div
                                  className="usage-value"
                                  title={`관측 ${new Date(value.observed_ms).toLocaleString("ko-KR")}`}
                                >
                                  <strong>{value.used_percent}%</strong> /{" "}
                                  {value.max_percent}%
                                  {reached && <span> · 한도 도달</span>}
                                </div>
                                <meter
                                  min={0}
                                  max={100}
                                  value={value.used_percent}
                                  aria-label={`${provider} ${window === "5h" ? "5시간" : "주간"} 사용률`}
                                />
                                <small>
                                  리셋{" "}
                                  {new Date(value.resets_ms).toLocaleString(
                                    "ko-KR",
                                    {
                                      month: "numeric",
                                      day: "numeric",
                                      hour: "2-digit",
                                      minute: "2-digit",
                                      hour12: false,
                                    },
                                  )}
                                </small>
                              </td>
                            );
                          })}
                        </tr>
                      ),
                    )}
                  </tbody>
                </table>
              )}
            </section>
          )}
          {task ? (
            <>
              <div className="task-heading">
                <div>
                  <h1>{task.prompt}</h1>
                  <p>
                    {statuses[task.status] ?? task.status}
                    {task.provider && ` · ${task.provider}`} · {task.workspace}
                  </p>
                </div>
                {["queued", "running"].includes(task.status) && (
                  <button
                    onClick={() => {
                      void cancel();
                    }}
                  >
                    중단
                  </button>
                )}
              </div>
              {task.reason && (
                <p
                  className={task.status === "paused" ? "notice" : "reason"}
                  aria-live="polite"
                >
                  {task.reason}
                </p>
              )}
              <section className="task-report" aria-label="작업 사용량과 전환">
                <h2>작업 사용량과 전환</h2>
                {report?.id !== task.id ? (
                  <p>사용량 기록을 불러오는 중입니다.</p>
                ) : (
                  <>
                    <p>
                      모의 실행은 실제 AI 호출이 없어 토큰·추가 API 비용이
                      0입니다. 이전 버전의 누락된 기록은 확인 불가로 표시합니다.
                    </p>
                    {report.runs.length === 0 ? (
                      <p>
                        아직 시작한 실행이 없습니다. AI 사용 모델 없음 · 토큰 0
                        · 추가 API 비용 $0.00
                      </p>
                    ) : (
                      <>
                        <table>
                          <thead>
                            <tr>
                              <th>실행 / 모델</th>
                              <th>입력 토큰</th>
                              <th>출력 토큰</th>
                              <th>추가 API 비용</th>
                            </tr>
                          </thead>
                          <tbody>
                            {report.runs.map((run) => (
                              <tr key={run.id}>
                                <th>
                                  #{run.id} · {run.provider || "확인 불가"}
                                  <small>
                                    {run.source === "fixture"
                                      ? "모의 실행 · 실제 모델 없음"
                                      : "이전 기록 · 확인 불가"}
                                  </small>
                                </th>
                                <td>
                                  {run.input_tokens?.toLocaleString() ??
                                    "확인 불가"}
                                </td>
                                <td>
                                  {run.output_tokens?.toLocaleString() ??
                                    "확인 불가"}
                                </td>
                                <td>
                                  {run.cost_usd_micros === null
                                    ? "확인 불가"
                                    : `$${(run.cost_usd_micros / 1_000_000).toFixed(2)}`}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                        {report.runs.some(
                          (run) => run.source === "unknown",
                        ) && (
                          <p>
                            이전 실행의 사용량·전환 지점이 누락돼 전체 합계를
                            확인할 수 없습니다.
                          </p>
                        )}
                        {report.runs
                          .filter((run) => run.switch_from)
                          .map((run) => (
                            <p key={run.id} className="fallback">
                              <strong>
                                {run.switch_from} → {run.provider}
                              </strong>
                              <br />
                              {run.previous_run === 0
                                ? "기본 실행 시작 전"
                                : `실행 #${run.previous_run}의 진행 이벤트 ${run.previous_seq} 이후`}{" "}
                              → 실행 #{run.id} 시작 (
                              {new Date(run.started_ms).toLocaleString("ko-KR")}
                              )<br />
                              {run.switch_reason}
                            </p>
                          ))}
                      </>
                    )}
                  </>
                )}
              </section>
              <ol className="events" aria-label="실행 기록">
                {events.map((event) => (
                  <li
                    key={event.id}
                    className={event.kind === "fallback" ? "fallback" : ""}
                  >
                    <span className="dot" />
                    <div>{event.message}</div>
                    <small>#{event.run_id}</small>
                  </li>
                ))}
              </ol>
            </>
          ) : (
            <div className="empty">
              <h1>실행 흐름을 확인하세요</h1>
              <p>
                왼쪽에서 모의 작업을 시작하면 진행과 종료 근거가 표시됩니다.
              </p>
            </div>
          )}
        </section>
      </main>
      <footer>
        임시 검증 화면 · 실제 모델과 프로젝트 편집은 다음 단계에서 연결합니다.
      </footer>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);

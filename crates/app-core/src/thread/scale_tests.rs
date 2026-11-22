// Measurement aid, not a contract: how thread projection cost grows with the
// number of role calls in one task. Run in release:
// cargo test --release -p app-core --lib thread_projection_scale -- --ignored --nocapture
use super::*;
use crate::content::{ContentOperation, ContentStatus};
use crate::timeline::TimelineStream;
use std::time::Instant;

const CHECKPOINTS: [usize; 4] = [25, 50, 100, 200];
const REPS: usize = 7;
// Role calls per Lead attempt.
const CALLS_PER_LEAD: usize = 5;

fn attempt_json(id: i64, task: i64, role: &str, parent: Option<i64>, ended: bool) -> String {
    serde_json::json!({
        "id":id,"task_id":task,"parent_attempt":parent,
        "assignment":{"model":{"provider":"openai","account":"local","product":"codex","model":"fixture"},"role":role,"billing":"Subscription","writes_workspace":false},
        "reason":"Scale measurement","started_ms":id,"ended_ms":if ended { Some(id + 1) } else { None },"last_seq":0,
        "stop_requested":null,"outcome":if ended { Some("Succeeded") } else { None },"stop":null,"previous_attempt":null,"previous_seq":null,"input_checkpoint":null
    })
    .to_string()
}

struct Sim {
    _root: tempfile::TempDir,
    store: Store,
    task: i64,
    lead_role: String,
    next_attempt: i64,
    leads: Vec<i64>,
    instructions: String,
    detail: String,
}

impl Sim {
    fn new() -> Self {
        let (root, mut store, task) = project();
        let lead_role = store.default_crew().unwrap().config.orchestrator.unwrap();
        let tx = store.db.transaction().unwrap();
        crate::store::state(&tx, task, crate::TaskState::Running).unwrap();
        tx.execute(
            "INSERT OR IGNORE INTO timeline_heads(task_id) VALUES(?1)",
            [task],
        )
        .unwrap();
        tx.execute(
            "UPDATE timeline_heads SET capture_open=1 WHERE task_id=?1",
            [task],
        )
        .unwrap();
        tx.commit().unwrap();
        store.thread_open(task, 40).unwrap();
        store.thread_runtime(task, true, None).unwrap();
        let instructions =
            "Implement the change described below and report the files you touched. ".repeat(56); // ~4 KB of role instructions per chapter fact.
        Self {
            _root: root,
            store,
            task,
            lead_role,
            next_attempt: 1000,
            leads: vec![],
            instructions,
            detail: "x".repeat(1024),
        }
    }
    fn insert_attempt(&mut self, role: &str, parent: Option<i64>) -> i64 {
        self.next_attempt += 1;
        let id = self.next_attempt;
        self.store
            .db
            .execute(
                "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
                rusqlite::params![
                    id,
                    self.task,
                    attempt_json(id, self.task, role, parent, false)
                ],
            )
            .unwrap();
        id
    }
    fn end_attempt(&mut self, id: i64, role: &str, parent: Option<i64>) {
        self.store
            .db
            .execute(
                "UPDATE attempts SET data=?2 WHERE id=?1",
                rusqlite::params![id, attempt_json(id, self.task, role, parent, true)],
            )
            .unwrap();
        let mut e = self.sourced(id, TimelineKind::Cleanup, "Execution termination confirmed");
        e.payload = Some(TimelinePayload::Transition {
            end_reason: AttemptEndReason::Completed,
            instructions: None,
        });
        self.commit(e);
    }
    fn sourced(&self, attempt: i64, kind: TimelineKind, text: &str) -> TimelineEntry {
        let mut e = timeline::entry(kind, text.into());
        e.source = Some(timeline::source(&self.store.db, attempt).unwrap());
        e
    }
    fn admitted(&self, attempt: i64) -> TimelineEntry {
        let mut e = self.sourced(attempt, TimelineKind::Assignment, "Agent assigned");
        e.payload = Some(TimelinePayload::Assignment { instructions: None });
        e
    }
    fn session_started(&self, attempt: i64) -> TimelineEntry {
        let mut e = self.sourced(attempt, TimelineKind::Task, "Role session started");
        e.payload = Some(TimelinePayload::Assignment {
            instructions: Some(self.instructions.clone()),
        });
        e
    }
    fn role_call(&self, lead: i64) -> TimelineEntry {
        let mut e = self.sourced(lead, TimelineKind::Handoff, "Coding");
        e.detail = self.instructions.clone();
        e.payload = Some(TimelinePayload::RoleCall {
            role: "Coding".into(),
            instructions: self.instructions.clone(),
            purpose: crate::Purpose::Work,
        });
        e
    }
    fn tool(&self, attempt: i64, item: &str, status: &str) -> TimelineEntry {
        let mut e = self.sourced(attempt, TimelineKind::Tool, "");
        e.detail = self.detail.clone();
        e.payload = Some(
            serde_json::from_value(serde_json::json!({
                "kind":"tool","activity":{"turn_id":"t","item_id":item,"status":status,
                "metadata":{"kind":"modify","targets":[{"path":format!("src/{item}.rs"),"additions":12,"deletions":3}],
                "working_directory":null,"command":null}}
            }))
            .unwrap(),
        );
        e
    }
    fn chunk(&self, attempt: i64, item: &str, part: u32, last: bool) -> TimelineEntry {
        let mut e = self.sourced(
            attempt,
            TimelineKind::Answer,
            &"The change updates the handler and its tests; ".repeat(3),
        );
        e.stream = Some(TimelineStream {
            started_ms: Some(1),
            ended_ms: last.then_some(2),
            turn_id: "t".into(),
            item_id: item.into(),
            part,
            operation: ContentOperation::Append,
            status: if last {
                ContentStatus::Complete
            } else {
                ContentStatus::Streaming
            },
        });
        e
    }
    fn commit(&mut self, e: TimelineEntry) {
        let tx = self.store.db.transaction().unwrap();
        timeline::append(&tx, self.task, e).unwrap();
        tx.commit().unwrap();
    }
    /// Median milliseconds of appending `e`, each run rolled back.
    fn time_append(&mut self, e: &TimelineEntry) -> f64 {
        median(
            (0..REPS)
                .map(|_| {
                    let tx = self.store.db.transaction().unwrap();
                    let start = Instant::now();
                    timeline::append(&tx, self.task, e.clone()).unwrap();
                    let ms = start.elapsed().as_secs_f64() * 1e3;
                    drop(tx);
                    ms
                })
                .collect(),
        )
    }
    fn stream(&mut self, attempt: i64, item: &str, parts: u32) {
        for part in 0..parts {
            let e = self.chunk(attempt, item, part, part + 1 == parts);
            self.commit(e);
        }
    }
    fn lead(&self) -> i64 {
        *self.leads.last().unwrap()
    }
    fn start_lead(&mut self) {
        if let Some(&lead) = self.leads.last() {
            let role = self.lead_role.clone();
            self.end_attempt(lead, &role, None);
        }
        let role = self.lead_role.clone();
        let lead = self.insert_attempt(&role, None);
        self.leads.push(lead);
        let e = self.admitted(lead);
        self.commit(e);
    }
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn slope(points: &[(usize, f64)]) -> f64 {
    let xs: Vec<f64> = points.iter().map(|(k, _)| (*k as f64).ln()).collect();
    let ys: Vec<f64> = points.iter().map(|(_, v)| v.max(1e-6).ln()).collect();
    let n = xs.len() as f64;
    let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
    let num: f64 = xs.iter().zip(&ys).map(|(x, y)| (x - mx) * (y - my)).sum();
    let den: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
    num / den
}

#[test]
#[ignore = "measurement aid; run in release with --ignored --nocapture"]
fn thread_projection_scale() {
    const NAMES: [&str; 12] = [
        "a assignment (child, 4KB)",
        "a' admitted (child)",
        "b tool (child)",
        "b' tool (lead)",
        "c chunk (child)",
        "c' chunk (lead)",
        "d runtime flip",
        "e open warm",
        "e' open cold",
        "f tool after mismatch",
        "chapter facts decode",
        "build per call",
    ];
    let mut sim = Sim::new();
    let mut results: Vec<Vec<(usize, f64)>> = vec![vec![]; NAMES.len()];
    let mut built = Instant::now();
    for k in 1..=*CHECKPOINTS.last().unwrap() {
        let measure = CHECKPOINTS.contains(&k);
        if (k - 1) % CALLS_PER_LEAD == 0 {
            sim.start_lead();
        }
        let lead = sim.lead();
        // The Lead writes and works between calls.
        sim.stream(lead, &format!("lead-answer-{k}"), 10);
        let e = sim.tool(lead, &format!("lead-read-{k}"), "Running");
        sim.commit(e);
        let e = sim.tool(lead, &format!("lead-read-{k}"), "Completed");
        sim.commit(e);
        let e = sim.role_call(lead);
        sim.commit(e);
        let child = sim.insert_attempt("coding", Some(lead));
        let e = sim.admitted(child);
        if measure {
            results[1].push((k, sim.time_append(&e)));
        }
        sim.commit(e);
        let e = sim.session_started(child);
        if measure {
            results[0].push((k, sim.time_append(&e)));
        }
        sim.commit(e);
        for n in 0..3 {
            let e = sim.tool(child, &format!("edit-{k}-{n}"), "Running");
            if measure && n == 1 {
                results[2].push((k, sim.time_append(&e)));
                let lead_tool = sim.tool(lead, &format!("lead-probe-{k}"), "Running");
                results[3].push((k, sim.time_append(&lead_tool)));
            }
            sim.commit(e);
            let e = sim.tool(child, &format!("edit-{k}-{n}"), "Completed");
            sim.commit(e);
        }
        let item = format!("answer-{k}");
        for part in 0..10 {
            let e = sim.chunk(child, &item, part, part == 9);
            if measure && part == 5 {
                results[4].push((k, sim.time_append(&e)));
                let lead_chunk = sim.chunk(lead, &format!("lead-answer-{k}"), 10, false);
                results[5].push((k, sim.time_append(&lead_chunk)));
            }
            sim.commit(e);
        }
        sim.end_attempt(child, "coding", Some(lead));
        if measure {
            let (store, task) = (&sim.store, sim.task);
            let calls = (k - built_from(k)) as f64;
            results[11].push((k, built.elapsed().as_secs_f64() * 1e3 / calls));
            let chapters: i64 = store
                .db
                .query_row(
                    "SELECT count(*) FROM thread_facts WHERE task_id=?1 AND kind='chapter'",
                    [task],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(chapters as usize, k + sim.leads.len());
            let lead_ids = sim
                .leads
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let (lead_rows, lead_bytes): (i64, i64) = store.db.query_row(&format!("SELECT count(*),coalesce(sum(length(data)),0) FROM thread_rows WHERE task_id=?1 AND attempt_id IN ({lead_ids})"), [task], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            let (all_rows, all_bytes): (i64, i64) = store
                .db
                .query_row(
                    "SELECT count(*),sum(length(data)) FROM thread_rows WHERE task_id=?1",
                    [task],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            let (items, item_bytes): (i64, i64) = store.db.query_row("SELECT count(*),sum(length(data)) FROM thread_items WHERE task_id=?1 AND data IS NOT NULL", [task], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            let fact_bytes: i64 = store
                .db
                .query_row(
                    "SELECT sum(length(data)) FROM thread_facts WHERE task_id=?1",
                    [task],
                    |r| r.get(0),
                )
                .unwrap();
            let page = store.thread_open(task, 200).unwrap();
            assert!(page
                .items
                .iter()
                .any(|i| matches!(i.value, Item::Lead { .. })));
            assert!(page
                .items
                .iter()
                .any(|i| matches!(i.value, Item::Branch { .. })));
            println!(
                "K={k}: chapters={chapters} leads={} lead_rows={lead_rows} ({} KB) rows={all_rows} ({} KB) items={items} ({} KB) facts={} KB",
                sim.leads.len(),
                lead_bytes / 1024,
                all_bytes / 1024,
                item_bytes / 1024,
                fact_bytes / 1024
            );
            // d: thread_runtime running flag flips (each one runs recontext).
            let mut flips = vec![];
            for _ in 0..REPS.div_ceil(2) {
                for running in [false, true] {
                    let start = Instant::now();
                    store.thread_runtime(task, running, None).unwrap();
                    flips.push(start.elapsed().as_secs_f64() * 1e3);
                }
            }
            results[6].push((k, median(flips)));
            results[7].push((
                k,
                median(
                    (0..REPS)
                        .map(|_| {
                            let start = Instant::now();
                            store.thread_open(task, 40).unwrap();
                            start.elapsed().as_secs_f64() * 1e3
                        })
                        .collect(),
                ),
            ));
            results[8].push((
                k,
                median(
                    (0..3)
                        .map(|_| {
                            for table in [
                                "thread_items",
                                "thread_rows",
                                "thread_facts",
                                "thread_heads",
                            ] {
                                store
                                    .db
                                    .execute(
                                        &format!("DELETE FROM {table} WHERE task_id=?1"),
                                        [task],
                                    )
                                    .unwrap();
                            }
                            let start = Instant::now();
                            store.thread_open(task, 40).unwrap();
                            start.elapsed().as_secs_f64() * 1e3
                        })
                        .collect(),
                ),
            ));
            // The opening backfill derives running from the saved state; keep the host flag aligned.
            store.thread_runtime(task, true, None).unwrap();
            results[10].push((
                k,
                median(
                    (0..REPS)
                        .map(|_| {
                            let start = Instant::now();
                            let mut query = store.db.prepare("SELECT data FROM thread_facts WHERE task_id=?1 AND kind='chapter' ORDER BY id").unwrap();
                            let n = query
                                .query_map([task], |r| r.get::<_, String>(0))
                                .unwrap()
                                .map(|raw| crate::store::decode::<AttemptChapter>(raw.unwrap()).unwrap())
                                .collect::<Vec<_>>()
                                .len();
                            assert_eq!(n as i64, chapters);
                            start.elapsed().as_secs_f64() * 1e3
                        })
                        .collect(),
                ),
            ));
            // f: the host flag disagrees with the saved state, so the next
            // non-stream entry re-projects every chapter.
            store.thread_runtime(task, false, None).unwrap();
            let probe = sim.tool(lead, &format!("lead-mismatch-{k}"), "Running");
            results[9].push((k, sim.time_append(&probe)));
            sim.store.thread_runtime(sim.task, true, None).unwrap();
            built = Instant::now();
        }
    }
    println!("\nmedian ms of {REPS} runs (cold open: 3); slope = log-log growth exponent");
    print!("{:<28}", "");
    for k in CHECKPOINTS {
        print!("{:>10}", format!("K={k}"));
    }
    println!("{:>8}", "slope");
    for (name, points) in NAMES.iter().zip(&results) {
        print!("{name:<28}");
        for (_, ms) in points {
            print!("{ms:>10.3}");
        }
        println!("{:>8.2}", slope(points));
    }
}

/// The first call built since the previous checkpoint.
fn built_from(k: usize) -> usize {
    CHECKPOINTS
        .iter()
        .rev()
        .find(|c| **c < k)
        .copied()
        .unwrap_or(0)
}

fn thread_items(store: &Store, task: i64) -> Vec<(String, String)> {
    store
        .db
        .prepare(
            "SELECT id,data FROM thread_items WHERE task_id=?1 AND data IS NOT NULL ORDER BY id",
        )
        .unwrap()
        .query_map([task], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

// A running flag or question change projects only `Input::turn_dependents`;
// the result must equal projecting everything again.
#[test]
fn a_turn_flip_projects_what_a_whole_reprojection_would() {
    let mut sim = Sim::new();
    for k in 1..=4 {
        if k % 2 == 1 {
            sim.start_lead();
        }
        let lead = sim.lead();
        sim.stream(lead, &format!("lead-answer-{k}"), 3);
        let e = sim.role_call(lead);
        sim.commit(e);
        let child = sim.insert_attempt("coding", Some(lead));
        let e = sim.admitted(child);
        sim.commit(e);
        let e = sim.session_started(child);
        sim.commit(e);
        sim.stream(child, &format!("answer-{k}"), 3);
        // The last role call stays running.
        if k < 4 {
            sim.end_attempt(child, "coding", Some(lead));
        }
    }
    for (running, question) in [
        (false, None),
        (true, Some("Which approach?")),
        (false, Some("Which approach?")),
        (true, None),
    ] {
        sim.store
            .thread_runtime(sim.task, running, question)
            .unwrap();
        let narrow = thread_items(&sim.store, sim.task);
        storage::reproject_all(&sim.store.db, sim.task).unwrap();
        assert_eq!(
            narrow,
            thread_items(&sim.store, sim.task),
            "running={running} question={question:?}"
        );
    }
}

// Each appended entry projects only what it changes; after every role call the
// thread must equal projecting everything again.
#[test]
fn appends_project_what_a_whole_reprojection_would() {
    let mut sim = Sim::new();
    for k in 1..=6 {
        if k % 3 == 1 {
            sim.start_lead();
        }
        let lead = sim.lead();
        sim.stream(lead, &format!("lead-answer-{k}"), 2);
        let e = sim.role_call(lead);
        sim.commit(e);
        let child = sim.insert_attempt("coding", Some(lead));
        let e = sim.admitted(child);
        sim.commit(e);
        let e = sim.session_started(child);
        sim.commit(e);
        sim.stream(child, &format!("answer-{k}"), 2);
        sim.end_attempt(child, "coding", Some(lead));
        let appended = thread_items(&sim.store, sim.task);
        storage::reproject_all(&sim.store.db, sim.task).unwrap();
        assert_eq!(
            appended,
            thread_items(&sim.store, sim.task),
            "after role call {k}"
        );
    }
}

// A Lead admitted after a higher-numbered one can become its role's first
// chapter; the projection must still equal a whole re-projection.
#[test]
fn a_lead_admitted_out_of_order_projects_what_a_whole_reprojection_would() {
    let mut sim = Sim::new();
    let role = sim.lead_role.clone();
    // Started first, admitted after the next Lead.
    let earlier = sim.insert_attempt(&role, None);
    sim.start_lead();
    let later = sim.lead();
    sim.stream(later, "lead-answer-later", 2);
    let e = sim.admitted(earlier);
    sim.commit(e);
    sim.stream(earlier, "lead-answer-earlier", 2);
    let appended = thread_items(&sim.store, sim.task);
    storage::reproject_all(&sim.store.db, sim.task).unwrap();
    assert_eq!(appended, thread_items(&sim.store, sim.task));
}

// Measurement aid, not a contract: what one task-view refresh costs as the
// task grows. The page sends one `poll` per `core-changed` TASK notice; the
// host answers it with `AppHost::current`, whose reads are timed here one by
// one and together. Run in release:
// cargo test --release -p app-core --lib task_refresh_scale -- --ignored --nocapture
struct History {
    calls: Vec<serde_json::Value>,
    tool: i64,
    output: String,
    pad: String,
    report: String,
}

impl History {
    fn new() -> Self {
        Self {
            calls: vec![],
            tool: 0,
            output: "test result: ok. 12 passed; 0 failed; ".repeat(50),
            pad: "p".repeat(1500),
            report: "Changed the handler and its tests; all checks pass. ".repeat(40),
        }
    }
    /// The rows an attempt leaves beside its timeline: usage, provider state,
    /// process, prompt inputs, a speed observation and checkpoints.
    fn attempt_rows(&self, sim: &Sim, attempt: i64, turns: u64) {
        let db = &sim.store.db;
        let usage = serde_json::json!({"meter":"turn","model":"fixture","input_tokens":120000,"output_tokens":4000,"is_final":true});
        db.execute(
            "INSERT INTO usage VALUES(?1,'turn',?2)",
            rusqlite::params![attempt, usage.to_string()],
        )
        .unwrap();
        let state = serde_json::json!({"turns_started":turns,"protocol_failed":false,"thread_id":"fixture","state":self.pad});
        db.execute(
            "INSERT INTO provider_states VALUES(?1,?2)",
            rusqlite::params![attempt, state.to_string()],
        )
        .unwrap();
        let process = serde_json::json!({"attempt_id":attempt,"phase":"GroupStopped","leader":null,"members":[],"exit_code":0,"exit_signal":null});
        db.execute(
            "INSERT INTO processes VALUES(?1,?2)",
            rusqlite::params![attempt, process.to_string()],
        )
        .unwrap();
        for turn in 1..=turns {
            let input = serde_json::json!({"turn":turn,"shape":if turn == 1 { "full" } else { "delta" },"total_bytes":9000,"session_bytes":4000,"pieces":{"rules":4000,"instructions":4000,"reports":1000},"resumed":turn > 1,"lead":false,"purpose":"work","decision_repair":false});
            db.execute(
                "INSERT INTO prompt_inputs VALUES(?1,?2,?3)",
                rusqlite::params![attempt, turn as i64, input.to_string()],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO speed_observations VALUES(?1,'speed',?2)",
            rusqlite::params![
                attempt,
                serde_json::json!({"source_id":"speed","applied":"standard"}).to_string()
            ],
        )
        .unwrap();
        for seq in [0, 1] {
            let checkpoint = serde_json::json!({"id":0,"task_id":sim.task,"attempt_id":attempt,"seq":seq,"created_ms":attempt,
                "workspace_revision":"0123456789abcdef","workspace_snapshot":{"phase":"Saved","commit":"0123456789abcdef0123456789abcdef01234567","error":null},
                "progress":{"completed":["Read the handler"],"remaining":[],"constraints":[]}});
            db.execute(
                "INSERT INTO checkpoints(task_id,data) VALUES(?1,?2)",
                rusqlite::params![sim.task, checkpoint.to_string()],
            )
            .unwrap();
        }
    }
    /// One provider-observed tool row, completed.
    fn tool(&mut self, sim: &Sim, attempt: i64, command: bool) {
        self.tool += 1;
        let tool = if command {
            serde_json::json!({"Command":{"command":"cargo test","directory":".","exit_code":0,"output":self.output,"output_truncated":false}})
        } else {
            serde_json::json!({"FileChange":{"paths":[format!("src/file{}.rs", self.tool)]}})
        };
        let item = format!("tool-{}", self.tool);
        let run = serde_json::json!({"started_ms":1,"id":0,"attempt_id":attempt,"turn_id":"t","item_id":item,"status":"Completed","tool":tool});
        sim.store
            .db
            .execute(
                "INSERT INTO agent_tools(task_id,attempt_id,turn_id,item_id,data) VALUES(?1,?2,'t',?3,?4)",
                rusqlite::params![sim.task, attempt, item, run.to_string()],
            )
            .unwrap();
    }
    fn workflow(&self, sim: &Sim, lead: i64) -> String {
        serde_json::json!({
            "task_id": sim.task, "revision": 1, "team": {"id":1,"revision":1},
            "action": {"kind":"model","request":{"role":sim.lead_role,"function":null,"model":{"provider":"openai","account":"local","product":"codex","model":"fixture"},"effort":"low","purpose":"work","instructions":"Continue","reason":"Scale measurement"}},
            "source": {"role":sim.lead_role,"function":null,"model":{"provider":"openai","account":"local","product":"codex","model":"fixture"},"effort":"low","purpose":"work","instructions":"Continue","reason":"Scale measurement"},
            "active": {"Model": lead}, "feedback": "", "user_message": null, "last_response": null,
            "calls": self.calls,
        })
        .to_string()
    }
}

fn time_ms(mut f: impl FnMut()) -> f64 {
    median(
        (0..REPS)
            .map(|_| {
                let start = Instant::now();
                f();
                start.elapsed().as_secs_f64() * 1e3
            })
            .collect(),
    )
}

#[test]
#[ignore = "measurement aid; run in release with --ignored --nocapture"]
fn task_refresh_scale() {
    const NAMES: [&str; 15] = [
        "refresh (report cached)",
        "refresh (report stale)",
        "  snapshot",
        "    workflow decode",
        "    running_commands",
        "    outstanding_messages",
        "  thread_runtime (no-op)",
        "  report_update hit",
        "  report_update miss",
        "  report display_value",
        "  thread_changes (1 chunk)",
        "  workspace_location",
        "  workspace_restore_status",
        "  blocking_problems",
        "  reply to_string",
    ];
    let mut sim = Sim::new();
    let mut history = History::new();
    let mut runtime = crate::interactive::TaskRuntime::try_new(
        &sim.store.path,
        crate::interactive::RuntimeConfig {
            clients: Vec::new(),
            catalog: Vec::new(),
            policy: crate::Policy {
                revision: "fixture".into(),
                models: Vec::new(),
            },
        },
    )
    .unwrap();
    let mut results: Vec<Vec<(usize, f64)>> = vec![vec![]; NAMES.len()];
    for k in 1..=*CHECKPOINTS.last().unwrap() {
        if (k - 1) % CALLS_PER_LEAD == 0 {
            if let Some(&ended) = sim.leads.last() {
                history.attempt_rows(&sim, ended, CALLS_PER_LEAD as u64);
            }
            sim.start_lead();
        }
        let lead = sim.lead();
        sim.stream(lead, &format!("lead-answer-{k}"), 10);
        history.tool(&sim, lead, true);
        let e = sim.role_call(lead);
        sim.commit(e);
        let child = sim.insert_attempt("coding", Some(lead));
        let e = sim.admitted(child);
        sim.commit(e);
        let e = sim.session_started(child);
        sim.commit(e);
        for n in 0..3 {
            for status in ["Running", "Completed"] {
                let e = sim.tool(child, &format!("edit-{k}-{n}"), status);
                sim.commit(e);
            }
            history.tool(&sim, child, false);
            history.tool(&sim, child, true);
        }
        sim.stream(child, &format!("answer-{k}"), 10);
        sim.end_attempt(child, "coding", Some(lead));
        history.attempt_rows(&sim, child, 2);
        history.calls.push(serde_json::json!({"role":"coding","purpose":"work","instructions":sim.instructions,"attempt_id":child,"report":history.report,"undelivered":false}));
        if !CHECKPOINTS.contains(&k) {
            continue;
        }
        let data = history.workflow(&sim, lead);
        sim.store
            .db
            .execute(
                "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2) ON CONFLICT(task_id) DO UPDATE SET data=excluded.data",
                rusqlite::params![sim.task, data],
            )
            .unwrap();
        let controller = runtime.open_task(sim.task).unwrap();
        // The Lead streams one more chunk: what a refresh during a run reads.
        let since = sim.store.thread_changes(sim.task, 0).unwrap().head_revision;
        let e = sim.chunk(lead, &format!("refresh-{k}"), 0, false);
        sim.commit(e);
        let (store, task) = (&sim.store, sim.task);
        let (report_revision, _) = store.report_update(task, None).unwrap();
        let control = controller.snapshot().unwrap();
        let refresh = |known: Option<i64>| {
            let control = controller.snapshot().unwrap();
            store
                .thread_runtime(task, true, control.question.as_deref())
                .unwrap();
            let (revision, report) = store.report_update(task, known).unwrap();
            let report = report
                .as_ref()
                .map(crate::TaskReport::display_value)
                .transpose()
                .unwrap();
            let thread = serde_json::to_value(store.thread_changes(task, since).unwrap()).unwrap();
            let reply = serde_json::json!({ "control": control, "report": report, "report_revision": revision,
                "workspace": store.workspace_location(task).unwrap(),
                "workspace_restore": store.workspace_restore_status(task).unwrap(),
                "blocking_problems": store.blocking_problems(task).unwrap(),
                "thread": thread });
            serde_json::to_string(&reply).unwrap().len()
        };
        let mut reply_bytes = [0; 2];
        let mut timed = vec![
            time_ms(|| reply_bytes[0] = refresh(Some(report_revision))),
            time_ms(|| reply_bytes[1] = refresh(None)),
            time_ms(|| {
                controller.snapshot().unwrap();
            }),
            time_ms(|| {
                store.workflow(task).unwrap().unwrap();
            }),
            time_ms(|| {
                store.running_commands(task).unwrap();
            }),
            time_ms(|| {
                store.outstanding_messages(task).unwrap();
            }),
            time_ms(|| store.thread_runtime(task, true, None).unwrap()),
            time_ms(|| {
                assert!(store
                    .report_update(task, Some(report_revision))
                    .unwrap()
                    .1
                    .is_none())
            }),
            time_ms(|| {
                store.report_update(task, None).unwrap();
            }),
        ];
        let report = store.report_update(task, None).unwrap().1.unwrap();
        timed.push(time_ms(|| {
            report.display_value().unwrap();
        }));
        timed.push(time_ms(|| {
            store.thread_changes(task, since).unwrap();
        }));
        timed.push(time_ms(|| {
            store.workspace_location(task).unwrap();
        }));
        timed.push(time_ms(|| {
            assert!(store.workspace_restore_status(task).unwrap().is_none());
        }));
        timed.push(time_ms(|| {
            store.blocking_problems(task).unwrap();
        }));
        let reply = serde_json::json!({"control": control, "report": report.display_value().unwrap(),
            "thread": store.thread_changes(task, since).unwrap()});
        timed.push(time_ms(|| {
            serde_json::to_string(&reply).unwrap();
        }));
        for (series, ms) in results.iter_mut().zip(timed) {
            series.push((k, ms));
        }
        let bytes = |sql: &str| -> (i64, i64) {
            store
                .db
                .query_row(sql, [task], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
        };
        let attempts = bytes("SELECT count(*),sum(length(data)) FROM attempts WHERE task_id=?1");
        let tools = bytes("SELECT count(*),sum(length(data)) FROM agent_tools WHERE task_id=?1");
        let checkpoints =
            bytes("SELECT count(*),sum(length(data)) FROM checkpoints WHERE task_id=?1");
        let flow = bytes("SELECT count(*),sum(length(data)) FROM orchestrations WHERE task_id=?1");
        println!(
            "K={k}: attempts={} ({} KB) agent_tools={} ({} KB) checkpoints={} ({} KB) workflow {} KB; reply {} KB cached, {} KB stale",
            attempts.0, attempts.1 / 1024, tools.0, tools.1 / 1024, checkpoints.0, checkpoints.1 / 1024,
            flow.1 / 1024, reply_bytes[0] / 1024, reply_bytes[1] / 1024
        );
        drop(controller);
        let e = sim.chunk(lead, &format!("refresh-{k}"), 1, true);
        sim.commit(e);
    }
    println!("\nmedian ms of {REPS} runs; slope = log-log growth exponent");
    print!("{:<30}", "");
    for k in CHECKPOINTS {
        print!("{:>10}", format!("K={k}"));
    }
    println!("{:>8}", "slope");
    for (name, points) in NAMES.iter().zip(&results) {
        print!("{name:<30}");
        for (_, ms) in points {
            print!("{ms:>10.3}");
        }
        println!("{:>8.2}", slope(points));
    }
}

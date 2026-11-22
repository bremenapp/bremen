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

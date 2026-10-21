//! Optional public model claims. These never enter verification or role evidence.
use super::*;
use rusqlite::{params, Connection};
use serde::Deserializer;

const CONTEXT_BYTES: usize = 16 * 1024;
const MAX_NOTES: usize = 16;
const TEXT_BYTES: usize = 2048;

impl WorkNote {
    fn valid(&self) -> bool {
        let text = match self {
            Self::Fact { text, references } => {
                if references.is_empty()
                    || references.len() > 8
                    || references
                        .iter()
                        .any(|r| r.trim().is_empty() || r.len() > 512)
                {
                    return false;
                }
                text
            }
            Self::Question { text, target } => {
                if target.trim().is_empty() || target.len() > 256 {
                    return false;
                }
                text
            }
            Self::Concern { text } => text,
        };
        !text.trim().is_empty() && text.len() <= TEXT_BYTES
    }
}

// An optional malformed note never spends a repair call or rejects valid work.
pub(super) fn deserialize<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<WorkNote>, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    Ok(raw
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| serde_json::from_value::<WorkNote>(v.clone()).ok())
        .filter(WorkNote::valid)
        .take(MAX_NOTES)
        .collect())
}

pub(super) fn save(
    db: &Connection,
    task_id: i64,
    attempt_id: i64,
    notes: &[WorkNote],
) -> Result<()> {
    if notes.is_empty() {
        return Ok(());
    }
    let owner = attempt(db, attempt_id)?;
    ensure!(owner.task_id == task_id, "note belongs to another task");
    let crew = crate::limits::effective_execution(db, task_id)?;
    let mut accepted = Vec::new();
    for note in notes.iter().filter(|n| n.valid()).take(MAX_NOTES) {
        if let WorkNote::Question { target, .. } = note {
            if crew.config.role(target).is_err() {
                continue;
            }
        }
        db.execute(
            "INSERT INTO shared_notes(task_id,attempt_id,role,data) VALUES(?1,?2,?3,?4)",
            params![task_id, attempt_id, owner.assignment.role, encode(note)?],
        )?;
        accepted.push(SharedNote {
            id: db.last_insert_rowid(),
            attempt_id,
            role: owner.assignment.role.clone(),
            note: note.clone(),
        });
    }
    if !accepted.is_empty() {
        let mut event = crate::timeline::entry(
            crate::timeline::TimelineKind::Explanation,
            "Shared work notes · model claims",
        );
        event.source = Some(crate::timeline::source(db, attempt_id)?);
        event.notes = accepted;
        crate::timeline::append(db, task_id, event)?;
    }
    Ok(())
}

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, i64, String, String)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}
fn record(raw: (i64, i64, String, String)) -> Result<SharedNote> {
    Ok(SharedNote {
        id: raw.0,
        attempt_id: raw.1,
        role: raw.2,
        note: decode(raw.3)?,
    })
}

pub(super) fn authorize(
    db: &Connection,
    flow: &Workflow,
    attempt_id: i64,
    action: &mut Action,
) -> Result<()> {
    let owner = attempt(db, attempt_id)?;
    let crew = crate::limits::effective_execution(db, flow.task_id)?;
    let lead = crew.config.orchestrator.as_deref() == Some(owner.assignment.role.as_str());
    let mut requests = match action {
        Action::Model { request } => vec![request],
        Action::Check {
            on_failure,
            on_success,
            ..
        } => {
            let mut v = vec![on_failure];
            if let Some(next) = on_success {
                v.push(next.as_mut());
            }
            v
        }
        _ => vec![],
    };
    for request in &mut requests {
        if !lead {
            // A worker cannot expand its review context or forward another role's notes.
            let inherited = if request.role == owner.assignment.role {
                flow.source.note_refs.clone()
            } else {
                vec![]
            };
            ensure!(
                request.note_refs.is_empty() || request.note_refs == inherited,
                Rejected::new(
                    Issue::Format,
                    "only the lead may select shared notes for a handoff"
                )
            );
            request.note_refs = inherited;
        }
        ensure!(
            request.note_refs.len() <= 32,
            Rejected::new(Issue::Format, "too many shared note references")
        );
        request.note_refs.sort_unstable();
        request.note_refs.dedup();
        for id in &request.note_refs {
            let exists: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM shared_notes WHERE task_id=?1 AND id=?2)",
                params![flow.task_id, id],
                |r| r.get(0),
            )?;
            ensure!(
                exists,
                Rejected::new(
                    Issue::Format,
                    "shared note reference is not part of this task"
                )
            );
        }
    }
    Ok(())
}

#[derive(Serialize)]
pub(super) struct NoteContext {
    notes: Vec<SharedNote>,
    /// Only the size omission count; unselected review notes are not disclosed.
    omitted: usize,
    /// What this turn's record keeps about the notes; not sent to the model.
    #[serde(skip)]
    pub(super) measure: crate::NoteInput,
}

pub(super) fn context(
    db: &Connection,
    task_id: i64,
    request: &ModelRequest,
) -> Result<NoteContext> {
    let mut result = NoteContext {
        notes: vec![],
        omitted: 0,
        measure: Default::default(),
    };
    let total: i64 = db.query_row(
        "SELECT count(*) FROM shared_notes WHERE task_id=?1",
        [task_id],
        |r| r.get(0),
    )?;
    // Reserve space for the JSON envelope and omission count; measure encoded
    // bytes, including escapes, rather than raw character lengths.
    let mut bytes = 128;
    // Explicit handoff references take priority even when an older question
    // would otherwise fall outside the newest-note window.
    for id in &request.note_refs {
        if result.notes.iter().any(|n| n.id == *id) {
            continue;
        }
        let raw = db.query_row(
            "SELECT id,attempt_id,role,data FROM shared_notes WHERE task_id=?1 AND id=?2",
            params![task_id, id],
            read,
        )?;
        let note = record(raw)?;
        let size = encode(&note)?.len() + 1;
        if bytes + size > CONTEXT_BYTES {
            result.omitted += 1;
        } else {
            bytes += size;
            result.notes.push(note);
        }
    }
    if request.purpose != Purpose::Review {
        let mut query = db.prepare(
            "SELECT id,attempt_id,role,data FROM shared_notes WHERE task_id=?1 ORDER BY id DESC",
        )?;
        let rows = query.query_map([task_id], read)?;
        // Stop reading at the bound instead of loading the entire task journal.
        for raw in rows {
            let raw = raw?;
            if request.note_refs.contains(&raw.0) {
                continue;
            }
            let note = record(raw)?;
            let size = encode(&note)?.len() + 1;
            if bytes + size > CONTEXT_BYTES {
                break;
            }
            bytes += size;
            result.notes.push(note);
        }
        result.omitted = total as usize - result.notes.len();
    }
    result.notes.sort_by_key(|n| n.id);
    result.measure = crate::NoteInput {
        held: total as u64,
        selected: request.note_refs.len() as u64,
        sent: result.notes.len() as u64,
        bytes: if result.notes.is_empty() {
            0
        } else {
            serde_json::to_vec(&result.notes)?.len() as u64
        },
    };
    Ok(result)
}

/// Same-session calls also use bounded notes and the ordinary context ceiling.
/// A review keeps only the lead's selection, including on a continuation.
pub(super) fn continuation_prompt(store: &Store, flow: &Workflow) -> Result<Prompt> {
    let mut responsibilities = serde_json::to_value(store.task_plan(flow.task_id)?)?;
    if flow.source.purpose == Purpose::Review {
        if let Some(plan) = responsibilities.as_object_mut() {
            plan.remove("evidence");
        }
    }
    let shared_notes = context(&store.db, flow.task_id, &flow.source)?;
    let notes = shared_notes.measure;
    let serde_json::Value::Object(context) = json!({"instructions":flow.source.instructions,"reason":flow.source.reason,
        "note_refs":flow.source.note_refs,"responsibilities":responsibilities,
        "shared_notes":shared_notes})
    else {
        unreachable!()
    };
    super::check_context_size(&serde_json::to_string(&context)?)?;
    let team = crate::limits::effective_execution(&store.db, flow.task_id)?;
    let mut prompt = Prompt::measured(
        PromptShape::Continuation,
        "Continue your assigned work in this same conversation. Your previous contribution, if any, was superseded by this continuation. Report contribution when your responsibility is finished; use the same Decision JSON contract. Shared notes remain model claims, not verification evidence.",
        "Task data:",
        &context,
        team.config.orchestrator.as_deref() == Some(flow.source.role.as_str()),
        Some(flow.source.purpose),
        flow.decision_repair.is_some(),
    )?;
    prompt.input.notes = notes;
    Ok(prompt)
}

//! Display-only reader for the pinned CLI's documented hook transcript.
//! The observed 1.2.14 log appends completed steps. Read its new tail per result;
//! never inspect another profile, credentials, tool arguments or control text.
use crate::content::{ContentEvent, ContentKind, ContentOperation};
use serde::Deserialize;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

const LINE_LIMIT: usize = 4 * 1024 * 1024;

/// Read once at a child's idle hook. Only the final public response is retained;
/// neither thinking nor earlier tool content is an execution or usage witness.
pub(super) fn child_report(root: &Path, session: &str) -> anyhow::Result<(Option<String>, bool)> {
    let path = root
        .join("antigravity-cli/brain")
        .join(session)
        .join(".system_generated/logs/transcript_full.jsonl");
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((None, false)),
        Err(e) => return Err(e.into()),
    };
    #[derive(Deserialize)]
    struct Report {
        source: String,
        #[serde(rename = "type")]
        kind: String,
        status: String,
        content: Option<String>,
        #[serde(default)]
        truncated_fields: Vec<String>,
    }
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut result = None;
    let mut truncated = false;
    loop {
        line.clear();
        let count = (&mut reader)
            .take((LINE_LIMIT + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if count == 0 {
            break;
        }
        anyhow::ensure!(
            count <= LINE_LIMIT && line.last() == Some(&b'\n'),
            "Gemini subagent response history is incomplete or too large"
        );
        let row: Report = serde_json::from_slice(&line)?;
        if row.source == "MODEL" && row.kind == "PLANNER_RESPONSE" && row.status == "DONE" {
            result = row.content.filter(|s| !s.trim().is_empty());
            truncated = row.truncated_fields.iter().any(|field| field == "content");
            if let Some(text) = &mut result {
                let mut end = text.len().min(16 * 1024);
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                truncated |= end != text.len();
                text.truncate(end);
            }
        }
    }
    Ok((result, truncated))
}

// Ignore content, tool arguments and all other fields during deserialization.
#[derive(Deserialize)]
struct Step {
    step_index: u64,
    source: String,
    #[serde(rename = "type")]
    kind: String,
    status: String,
    thinking: Option<String>,
    #[serde(default)]
    truncated_fields: Vec<String>,
}

#[derive(Default)]
pub(super) struct Transcript {
    offset: u64,
    turn: u64,
    last_step: Option<u64>,
    pending: Vec<u8>,
    disabled: bool,
}

impl Transcript {
    pub fn resume(last_step: Option<u64>) -> Self {
        Self {
            last_step,
            disabled: last_step.is_none(),
            ..Self::default()
        }
    }
    pub fn last_step(&self) -> Option<u64> {
        (!self.disabled).then_some(self.last_step).flatten()
    }

    pub fn read(&mut self, root: &Path, session: &str, turn: u64) -> Vec<ContentEvent> {
        // The session is provider input, not a filesystem path.
        if self.disabled
            || session.is_empty()
            || session.len() > 128
            || !session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return Vec::new();
        }
        let path = root
            .join("antigravity-cli/brain")
            .join(session)
            .join(".system_generated/logs/transcript_full.jsonl");
        let Ok(mut file) = File::open(path) else {
            return Vec::new();
        };
        let Ok(length) = file.metadata().map(|m| m.len()) else {
            return Vec::new();
        };
        if length < self.offset {
            self.disabled = true;
            self.pending = Vec::new();
            return Vec::new();
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        // Bound buffering per record, not the combined input/output of a turn.
        // Snapshot the end so concurrent appends cannot prolong this read.
        let mut tail = file.take(length - self.offset);
        let mut chunk = [0; 8192];
        let mut events = Vec::new();
        while !self.disabled {
            let count = match tail.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(count) => count,
            };
            self.offset += count as u64;
            for byte in &chunk[..count] {
                if *byte != b'\n' {
                    if self.pending.len() == LINE_LIMIT {
                        self.disabled = true;
                        break;
                    }
                    self.pending.push(*byte);
                    continue;
                }
                let row = serde_json::from_slice::<Step>(&self.pending);
                self.pending.clear();
                let Ok(row) = row else {
                    self.disabled = true;
                    break;
                };
                let step = row.step_index;
                // Do not reinterpret rewritten steps as new turns or display them twice.
                if step != self.last_step.map_or(0, |previous| previous + 1)
                    || !matches!(row.status.as_str(), "DONE" | "ERROR")
                {
                    self.disabled = true;
                    break;
                }
                self.last_step = Some(step);
                if row.source == "USER_EXPLICIT" && row.kind == "USER_INPUT" {
                    self.turn += 1;
                }
                if self.turn != turn
                    || row.source != "MODEL"
                    || row.kind != "PLANNER_RESPONSE"
                    || row.status != "DONE"
                {
                    continue;
                }
                let Some(thinking) = row.thinking.as_deref().filter(|s| !s.trim().is_empty())
                else {
                    continue;
                };
                if events.len() == 32 {
                    self.disabled = true;
                    break;
                }
                let mut content = ContentEvent::new(
                    format!("{session}:{turn}"),
                    format!("thinking:{step}"),
                    ContentKind::Thinking,
                    ContentOperation::Replace,
                    thinking,
                );
                content.truncated |= row.truncated_fields.iter().any(|field| field == "thinking");
                events.push(content);
            }
        }
        if self.disabled {
            self.pending = Vec::new();
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::{fs, io::Write};

    fn setup() -> (tempfile::TempDir, std::path::PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let path = root
            .path()
            .join("antigravity-cli/brain/session/.system_generated/logs/transcript_full.jsonl");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        (root, path)
    }
    fn row(index: u64, source: &str, kind: &str, thinking: &str) -> Value {
        json!({"step_index":index,"source":source,"type":kind,"status":"DONE","thinking":thinking,
            "content":"control JSON must stay hidden","tool_calls":[{"arguments":"hidden"}],"signature":"hidden"})
    }
    fn append(path: &Path, rows: &[Value]) {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        for row in rows {
            writeln!(file, "{row}").unwrap();
        }
    }

    #[test]
    fn publishes_only_current_completed_model_thinking_once() {
        let (root, path) = setup();
        let mut reader = Transcript::default();
        assert!(reader.read(root.path(), "../session", 1).is_empty());
        assert!(reader.read(root.path(), "session", 1).is_empty());
        append(
            &path,
            &[
                row(0, "USER_EXPLICIT", "USER_INPUT", "user injection"),
                row(1, "MODEL", "PLANNER_RESPONSE", "첫 사고"),
                row(2, "MODEL", "GENERIC", "tool output"),
                row(3, "SYSTEM", "PLANNER_RESPONSE", "system injection"),
            ],
        );
        let events = reader.read(root.path(), "session", 1);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].text, "첫 사고");
        assert_eq!(events[0].turn_id, "session:1");
        assert_eq!(events[0].item_id, "thinking:1");
        assert_eq!(events[0].kind, ContentKind::Thinking);
        assert!(reader.read(root.path(), "session", 1).is_empty());
        append(
            &path,
            &[
                row(4, "USER_EXPLICIT", "USER_INPUT", ""),
                row(5, "MODEL", "PLANNER_RESPONSE", "다음 사고"),
            ],
        );
        let events = reader.read(root.path(), "session", 2);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].turn_id, "session:2");
        assert_eq!(events[0].text, "다음 사고");
        // A delayed previous turn is never assigned to the current turn.
        let events = Transcript::default().read(root.path(), "session", 2);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].text, "다음 사고");
    }

    #[test]
    fn partial_utf8_and_provider_truncation_keep_display_bounds() {
        for (repetitions, provider_truncated) in [(2000, true), (12000, false)] {
            let (root, path) = setup();
            let mut reader = Transcript::default();
            append(&path, &[row(0, "USER_EXPLICIT", "USER_INPUT", "")]);
            let text = "사고".repeat(repetitions);
            let mut thought = row(1, "MODEL", "PLANNER_RESPONSE", &text);
            if provider_truncated {
                thought["truncated_fields"] = json!(["thinking"]);
            }
            let bytes = format!("{thought}\n").into_bytes();
            let split = bytes.iter().position(|b| *b >= 128).unwrap() + 1;
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            file.write_all(&bytes[..split]).unwrap();
            assert!(reader.read(root.path(), "session", 1).is_empty());
            file.write_all(&bytes[split..]).unwrap();
            let events = reader.read(root.path(), "session", 1);
            assert_eq!(events.len(), 1);
            assert!(events[0].truncated);
            assert!(events[0].text.len() <= 64 * 1024);
            assert!(text.starts_with(&events[0].text));
            if provider_truncated {
                assert_eq!(events[0].text, text);
            }
            assert!(reader.read(root.path(), "session", 1).is_empty());
        }
    }

    #[test]
    fn large_valid_file_batches_preserve_current_and_later_thinking() {
        let (root, path) = setup();
        let replies: Vec<_> = (0..15)
            .map(|i| json!({"action":i,"result":{"content":"a".repeat(256*1024),"sha256":"0".repeat(64)}}))
            .collect();
        let input = super::super::file_results(replies).unwrap();
        crate::provider_io::JsonLines::validate_request(&super::super::user_message(&input))
            .unwrap();
        let actions: Vec<_> = (0..2)
            .map(|i| json!({"name":"sitta_write_file","path":format!("file{i}.txt"),"content":"b".repeat(175000),"expected_sha256":"0".repeat(64)}))
            .collect();
        let output = json!({"actions":actions,"summary":"Edited two files."});
        crate::provider_io::JsonLines::validate_request(&json!({"event":"result","result":{"structured_output":output,"response":output.to_string()}})).unwrap();
        let mut user = row(0, "USER_EXPLICIT", "USER_INPUT", "");
        user["content"] = input.into();
        let mut thought = row(1, "MODEL", "PLANNER_RESPONSE", "검사 후 수정합니다.");
        thought["tool_calls"] = json!([{"name":"finish","arguments":output}]);
        append(&path, &[user, thought]);
        assert!(fs::metadata(&path).unwrap().len() > 4 * 1024 * 1024);
        let mut reader = Transcript::default();
        let events = reader.read(root.path(), "session", 1);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].text, "검사 후 수정합니다.");
        assert!(reader.read(root.path(), "session", 1).is_empty());
        append(
            &path,
            &[
                row(2, "USER_EXPLICIT", "USER_INPUT", ""),
                row(3, "MODEL", "PLANNER_RESPONSE", "다음 검사입니다."),
            ],
        );
        let events = reader.read(root.path(), "session", 2);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].text, "다음 검사입니다.");
        assert_eq!(events[0].turn_id, "session:2");
    }

    #[test]
    fn terminal_errors_preserve_recovery_and_next_turn_thinking() {
        let (root, path) = setup();
        let mut error = row(
            2,
            "MODEL",
            "PLANNER_RESPONSE",
            "failed thinking must stay hidden",
        );
        error["status"] = "ERROR".into();
        append(
            &path,
            &[
                row(0, "USER_EXPLICIT", "USER_INPUT", ""),
                row(1, "MODEL", "PLANNER_RESPONSE", "첫 시도"),
                error,
                row(3, "MODEL", "PLANNER_RESPONSE", "복구 완료"),
            ],
        );
        let mut reader = Transcript::default();
        let events = reader.read(root.path(), "session", 1);
        assert_eq!(
            events.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
            ["첫 시도", "복구 완료"]
        );
        append(
            &path,
            &[
                row(4, "USER_EXPLICIT", "USER_INPUT", ""),
                row(5, "MODEL", "PLANNER_RESPONSE", "다음 턴"),
            ],
        );
        let events = reader.read(root.path(), "session", 2);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].text, "다음 턴");
        assert_eq!(events[0].turn_id, "session:2");
    }

    #[test]
    fn invalid_or_excessive_transcripts_disable_only_display() {
        for invalid in [
            "{}\n".to_owned(),
            "x".repeat(LINE_LIMIT + 1),
            format!("{}\n", row(2, "MODEL", "PLANNER_RESPONSE", "foreign")),
        ] {
            let (root, path) = setup();
            fs::write(&path, invalid).unwrap();
            let mut reader = Transcript::default();
            assert!(reader.read(root.path(), "session", 1).is_empty());
            assert!(reader.disabled);
            assert!(reader.pending.is_empty());
        }
        let (root, path) = setup();
        append(&path, &[row(0, "USER_EXPLICIT", "USER_INPUT", "")]);
        let mut reader = Transcript::default();
        reader.read(root.path(), "session", 1);
        fs::write(&path, "").unwrap();
        assert!(reader.read(root.path(), "session", 1).is_empty());
        assert!(reader.disabled);
    }
}

#[cfg(test)]
mod child_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn final_child_report_excludes_thinking_and_does_not_reuse_earlier_content() {
        let root = tempfile::tempdir().unwrap();
        let path = root
            .path()
            .join("antigravity-cli/brain/child/.system_generated/logs/transcript_full.jsonl");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let row = |content: Option<String>| {
            json!({"source":"MODEL", "type":"PLANNER_RESPONSE", "status":"DONE", "content":content, "thinking":"private thoughts"}).to_string() + "\n"
        };
        let long = "한".repeat(6000);
        std::fs::write(&path, row(Some(long.clone()))).unwrap();
        let (text, clipped) = child_report(root.path(), "child").unwrap();
        assert!(clipped);
        let text = text.unwrap();
        assert!(text.len() <= 16 * 1024 && long.starts_with(&text));
        std::fs::write(&path, row(Some("earlier".into())) + &row(None)).unwrap();
        assert_eq!(child_report(root.path(), "child").unwrap(), (None, false));
        assert_eq!(child_report(root.path(), "missing").unwrap(), (None, false));
        std::fs::write(&path, json!({"source":"MODEL", "type":"PLANNER_RESPONSE", "status":"DONE", "content":"provider prefix", "truncated_fields":["content"]}).to_string() + "\n").unwrap();
        assert_eq!(
            child_report(root.path(), "child").unwrap(),
            (Some("provider prefix".into()), true)
        );
    }
}

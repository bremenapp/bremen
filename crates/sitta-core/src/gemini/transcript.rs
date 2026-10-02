//! Display-only reader for the pinned CLI's documented hook transcript.
//! The observed 1.2.14 log appends completed steps. Read its new tail per result;
//! never inspect another profile, credentials, tool arguments or control text.
use crate::content::{ContentEvent, ContentKind, ContentOperation};
use serde::Deserialize;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

const READ_LIMIT: usize = 4 * 1024 * 1024;
const LINE_LIMIT: usize = READ_LIMIT;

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
        let result = (|| -> std::io::Result<Vec<u8>> {
            let length = file.metadata()?.len();
            if length < self.offset || length - self.offset > READ_LIMIT as u64 {
                // A replaced/truncated log or an excessive display tail cannot
                // be assigned safely. It must not fail the provider execution.
                self.disabled = true;
                return Ok(Vec::new());
            }
            file.seek(SeekFrom::Start(self.offset))?;
            let mut bytes = Vec::new();
            file.take(READ_LIMIT as u64).read_to_end(&mut bytes)?;
            Ok(bytes)
        })();
        let Ok(bytes) = result else { return Vec::new() };
        self.offset += bytes.len() as u64;
        let mut events = Vec::new();
        for byte in bytes {
            if byte != b'\n' {
                if self.pending.len() == LINE_LIMIT {
                    self.disabled = true;
                    break;
                }
                self.pending.push(byte);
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
            if step != self.last_step.map_or(0, |previous| previous + 1) || row.status != "DONE" {
                self.disabled = true;
                break;
            }
            self.last_step = Some(step);
            if row.source == "USER_EXPLICIT" && row.kind == "USER_INPUT" {
                self.turn += 1;
            }
            if self.turn != turn || row.source != "MODEL" || row.kind != "PLANNER_RESPONSE" {
                continue;
            }
            let Some(thinking) = row.thinking.as_deref().filter(|s| !s.trim().is_empty()) else {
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
    fn invalid_or_excessive_transcripts_disable_only_display() {
        for invalid in [
            "{}\n".to_owned(),
            "x".repeat(READ_LIMIT + 1),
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

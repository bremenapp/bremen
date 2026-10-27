//! Minimal display fallback: 1.4.2 streams child creation but no child-bound
//! final response. Read only that response at its confirmed idle hook.
use serde::Deserialize;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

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
            "Antigravity subagent response history is incomplete or too large"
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

#[cfg(test)]
mod child_tests {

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
        let (text, clipped) = super::child_report(root.path(), "child").unwrap();
        assert!(clipped);
        let text = text.unwrap();
        assert!(text.len() <= 16 * 1024 && long.starts_with(&text));
        std::fs::write(&path, row(Some("earlier".into())) + &row(None)).unwrap();
        assert_eq!(
            super::child_report(root.path(), "child").unwrap(),
            (None, false)
        );
        assert_eq!(
            super::child_report(root.path(), "missing").unwrap(),
            (None, false)
        );
        std::fs::write(&path, json!({"source":"MODEL", "type":"PLANNER_RESPONSE", "status":"DONE", "content":"provider prefix", "truncated_fields":["content"]}).to_string() + "\n").unwrap();
        assert_eq!(
            super::child_report(root.path(), "child").unwrap(),
            (Some("provider prefix".into()), true)
        );
    }
}

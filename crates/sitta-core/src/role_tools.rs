//! Crew tools transport plain instructions and reports. The CLI owns planning.
pub(crate) mod http;
use crate::{Attempt, CrewConfig, Purpose, Store};
use anyhow::{ensure, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;

pub(crate) const SERVER: &str = "sitta_crew";
pub(crate) const FINISH: &str = "sitta_finish";
pub(crate) const TITLE: &str = "sitta_title";
pub(crate) const ASK: &str = "sitta_ask";
pub(crate) const CAPABILITY: &str = "Crew tools";

#[derive(Clone, Debug)]
pub(crate) struct Call {
    pub receipt: Value,
    pub name: String,
    pub arguments: Value,
}

#[derive(Default)]
pub(crate) struct Tools {
    pub specs: Vec<Value>,
    pub pending: VecDeque<Call>,
}

pub(crate) fn is_lead(store: &Store, attempt: &Attempt) -> Result<bool> {
    Ok(store.workflow(attempt.task_id)?.is_some()
        && attempt.parent_attempt.is_none()
        && store
            .task_crew_revision(attempt.task_id)?
            .config
            .orchestrator
            .as_deref()
            == Some(attempt.assignment.role.as_str()))
}

pub(crate) fn name(index: usize) -> String {
    format!("sitta_role_{index}")
}

impl Tools {
    pub fn for_attempt(store: &Store, attempt: &Attempt) -> Result<Self> {
        if !is_lead(store, attempt)? {
            return Ok(Self::default());
        }
        let crew = store.task_crew_revision(attempt.task_id)?;
        Ok(Self {
            specs: specs(&crew.config),
            pending: VecDeque::new(),
        })
    }
    pub fn enabled(&self) -> bool {
        !self.specs.is_empty()
    }
    pub fn contains(&self, name: &str) -> bool {
        self.specs.iter().any(|s| s["name"] == name)
    }
    pub fn enqueue(&mut self, receipt: Value, name: &str, arguments: &Value) -> Result<()> {
        ensure!(self.contains(name), "This crew tool is unavailable");
        self.pending.push_back(Call {
            receipt,
            name: name.into(),
            arguments: arguments.clone(),
        });
        Ok(())
    }
}

pub(crate) fn specs(crew: &CrewConfig) -> Vec<Value> {
    // The lead works directly; it never calls itself as a role.
    let lead = crew.orchestrator.as_deref();
    let mut specs: Vec<_> = crew.roles.iter().enumerate().filter(|(_, role)| lead != Some(role.id.as_str())).map(|(index, role)| {
        let instructions: String = role.instructions.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(320).collect();
        let required = if role.required { "\nthe user marked this role as required for this crew" } else { "" };
        json!({"name":name(index),"description":format!("{}: {}{}", role.name, instructions, required),
            "inputSchema":{"type":"object","properties":{
                "instructions":{"type":"string","description":"Instructions for this role"},
                "purpose":{"type":"string","enum":["work","read_only","review"]}},
                "required":["instructions","purpose"],"additionalProperties":false}})
    }).collect();
    specs.push(json!({"name":TITLE,"description":"Name the task once in the request's language, a few words, before other tool calls.",
        "inputSchema":{"type":"object","properties":{"title":{"type":"string","minLength":1}},
            "required":["title"],"additionalProperties":false}}));
    specs.push(json!({"name":ASK,"description":"End this turn to ask the user a question with two to four choices, optionally recommending one by its zero-based index. Ask, here or in prose when choices do not fit, only when material ambiguity blocks the work or the choice depends on the user's taste or priorities, such as visual design, naming or a hard-to-reverse direction; otherwise decide from the evidence and continue.",
        "inputSchema":{"type":"object","properties":{
            "question":{"type":"string","minLength":1},
            "options":{"type":"array","minItems":2,"maxItems":4,"items":{"type":"object",
                "properties":{"label":{"type":"string","minLength":1},"description":{"type":"string"},
                    "preview":{"type":"string","description":"Workspace-relative path of a file that shows this choice (image, HTML, Markdown or patch), when seeing it helps the user decide"}},
                "required":["label","description"],"additionalProperties":false}},
            "recommended":{"type":"integer","minimum":0,"maximum":3}},
            "required":["question","options"],"additionalProperties":false}}));
    specs.push(json!({"name":FINISH,"description":"Finish the task with an optional one-line suggestion for the user's next instruction, then give your final response.",
        "inputSchema":{"type":"object","properties":{"suggestion":{"type":"string","pattern":"^[^\\r\\n\\u2028\\u2029]*$"}},"additionalProperties":false}}));
    specs
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Instructions {
    pub instructions: String,
    pub purpose: Purpose,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Title {
    pub title: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ask {
    pub question: String,
    pub options: Vec<Choice>,
    pub recommended: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Choice {
    label: String,
    description: String,
    #[serde(default)]
    preview: Option<String>,
}

impl Ask {
    /// Previews must be existing files inside the task's workspace.
    pub fn choices(
        self,
        workspace: &std::path::Path,
    ) -> Result<(String, Vec<crate::orchestration::QuestionOption>)> {
        ensure!(
            !self.question.trim().is_empty(),
            "The question must not be empty"
        );
        ensure!(
            (2..=4).contains(&self.options.len()),
            "Provide two to four choices"
        );
        ensure!(
            self.recommended.is_none_or(|i| i < self.options.len()),
            "The recommended index must refer to an option"
        );
        ensure!(
            self.options.iter().all(|o| !o.label.trim().is_empty()),
            "Choice labels must not be empty"
        );
        for preview in self.options.iter().filter_map(|o| o.preview.as_deref()) {
            preview_file(workspace, preview)?;
        }
        let mut choices: Vec<_> = self
            .options
            .into_iter()
            .enumerate()
            .map(|(i, o)| crate::orchestration::QuestionOption {
                label: o.label,
                description: o.description,
                recommended: self.recommended == Some(i),
                preview: o.preview,
            })
            .collect();
        if let Some(i) = self.recommended {
            let recommended = choices.remove(i);
            choices.insert(0, recommended);
        }
        Ok((self.question, choices))
    }
}

fn preview_file(workspace: &std::path::Path, preview: &str) -> Result<()> {
    let relative = std::path::Path::new(preview);
    ensure!(
        relative
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_))),
        "A preview must be a path inside the workspace: {preview}"
    );
    // A link must not lead the preview out of the workspace.
    let file = workspace.join(relative).canonicalize();
    ensure!(
        file.as_ref()
            .is_ok_and(|f| f.is_file() && workspace.canonicalize().is_ok_and(|w| f.starts_with(w))),
        "The preview file does not exist in the workspace: {preview}"
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Finish {
    pub suggestion: Option<String>,
}

impl Finish {
    pub fn suggestion(self) -> Result<Option<String>> {
        let Some(text) = self.suggestion else {
            return Ok(None);
        };
        ensure!(
            !text
                .chars()
                .any(|c| matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}')),
            "The suggestion must be one line"
        );
        Ok((!text.trim().is_empty()).then(|| text.trim().to_owned()))
    }
}

pub(crate) fn result(text: &str, success: bool) -> Value {
    json!({"content":[{"type":"text","text":text}],"isError":!success})
}

pub(crate) fn metadata(message: &Value, specs: &[Value]) -> Option<Value> {
    Some(match message["method"].as_str()? {
        "initialize" => json!({"protocolVersion":message["params"]["protocolVersion"],
            "capabilities":{"tools":{}},"serverInfo":{"name":SERVER,"version":env!("CARGO_PKG_VERSION")}}),
        "tools/list" => json!({"tools":specs}),
        "notifications/initialized" | "notifications/cancelled" | "ping" => json!({}),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_must_be_files_inside_the_workspace() -> Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("project");
        std::fs::create_dir_all(workspace.join("design"))?;
        std::fs::write(workspace.join("design/a.html"), "<p>a</p>")?;
        std::fs::write(root.path().join("outside.png"), "x")?;
        std::os::unix::fs::symlink(root.path().join("outside.png"), workspace.join("link.png"))?;
        let ask = |preview: &str| -> Ask {
            serde_json::from_value(json!({"question":"Which?","options":[
                {"label":"A","description":"a","preview":preview},
                {"label":"B","description":"b"}],"recommended":1}))
            .unwrap()
        };
        let (_, choices) = ask("design/a.html").choices(&workspace)?;
        assert_eq!(choices[1].preview.as_deref(), Some("design/a.html"));
        assert!(choices[0].recommended && choices[0].preview.is_none());
        for bad in [
            "../outside.png",
            "/etc/hosts",
            "link.png",
            "design",
            "missing.png",
        ] {
            assert!(ask(bad).choices(&workspace).is_err(), "{bad}");
        }
        Ok(())
    }
}

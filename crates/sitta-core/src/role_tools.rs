//! Crew tools transport plain instructions and reports. The CLI owns planning.
pub(crate) mod http;
use crate::{Attempt, CrewConfig, Purpose, Store};
use anyhow::{ensure, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;

pub(crate) const SERVER: &str = "sitta_crew";
pub(crate) const FINISH: &str = "sitta_finish";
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
    let mut specs: Vec<_> = crew.roles.iter().enumerate().map(|(index, role)| {
        let instructions: String = role.instructions.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(320).collect();
        let required = if role.required { "\nthe user marked this role as required for this crew" } else { "" };
        json!({"name":name(index),"description":format!("{}: {}{}", role.name, instructions, required),
            "inputSchema":{"type":"object","properties":{
                "instructions":{"type":"string","description":"Instructions for this role"},
                "purpose":{"type":"string","enum":["work","read_only","review"]}},
                "required":["instructions","purpose"],"additionalProperties":false}})
    }).collect();
    specs.push(json!({"name":FINISH,"description":"Finish the task, then give the user your final response.",
        "inputSchema":{"type":"object","properties":{},"additionalProperties":false}}));
    specs
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Instructions {
    pub instructions: String,
    pub purpose: Purpose,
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

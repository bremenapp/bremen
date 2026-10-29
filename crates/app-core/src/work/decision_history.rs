use super::{Decision, DecisionChange};
use crate::Store;
use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::BTreeMap;

/// One append-only decision chain. `current_id` is absent after cancellation;
/// entries retain the original text and every correction/cancellation in order.
#[derive(Clone, Debug, Serialize)]
pub struct DecisionHistory {
    pub root_id: i64,
    pub current_id: Option<i64>,
    pub entries: Vec<Decision>,
}

impl Store {
    pub fn work_decision_histories(
        &self,
        task: i64,
        include_inactive: bool,
    ) -> Result<Vec<DecisionHistory>> {
        let mut histories: Vec<DecisionHistory> = Vec::new();
        let mut locations = BTreeMap::new();
        for record in self.work_decisions(task)? {
            let index = match record.change {
                DecisionChange::Add { .. } => {
                    histories.push(DecisionHistory {
                        root_id: record.id,
                        current_id: None,
                        entries: Vec::new(),
                    });
                    histories.len() - 1
                }
                DecisionChange::Amend { decision_id, .. }
                | DecisionChange::Cancel { decision_id, .. } => *locations
                    .get(&decision_id)
                    .context("The decision history is missing an earlier record")?,
            };
            histories[index].current_id =
                (!matches!(record.change, DecisionChange::Cancel { .. })).then_some(record.id);
            locations.insert(record.id, index);
            histories[index].entries.push(record);
        }
        if !include_inactive {
            histories.retain(|history| history.current_id.is_some());
        }
        Ok(histories)
    }

    /// Any record ID in a chain resolves to its complete history.
    pub fn work_decision_history(&self, id: i64) -> Result<DecisionHistory> {
        let decision = self.work_decision(id)?;
        self.work_decision_histories(decision.task_id, true)?
            .into_iter()
            .find(|history| history.entries.iter().any(|entry| entry.id == id))
            .context("The decision history is missing this record")
    }
}

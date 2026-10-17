//! Model recommendations are ordinary metered tasks. Their output is a draft;
//! applying one uses the same revision and capability checks as a manual edit.
use crate::*;
use anyhow::{ensure, Context, Result};
use rusqlite::TransactionBehavior;
use serde::{Deserialize, Serialize};
use std::path::Path;

const TITLE: &str = "역할별 모델 추천";
const PREFIX: &str = "역할별 모델 추천\n";
const INPUT_MARKER: &str = "\nSitta role recommendation input:\n";

#[derive(Serialize, Deserialize)]
struct Input {
    roles: Vec<RoleRevision>,
    catalog: Vec<ModelCapabilities>,
}

/// Project the saved recommendation snapshot without encoding its JSON inside
/// another instruction string. Keep identity, constraints and capability data.
pub(crate) fn prompt_input<'a>(
    task: &Task,
    team: &'a ExecutionSnapshot,
) -> Result<Option<(&'a str, serde_json::Value)>> {
    if !task.request.starts_with(PREFIX)
        || team.config.name != TITLE
        || team.config.composition != CompositionKind::AdHoc
    {
        return Ok(None);
    }
    let Some((instructions, input)) = team.config.instructions.split_once(INPUT_MARKER) else {
        // A user-created team may share the display name and request prefix.
        return Ok(None);
    };
    // Keep the snapshot's tool availability verbatim. Serializing RoleRevision
    // would recompute it using today's adapter capabilities.
    let mut input: serde_json::Value = serde_json::from_str(input)?;
    ensure!(input["catalog"].is_array(), "추천 모델 목록이 없습니다");
    let roles = input
        .get_mut("roles")
        .and_then(serde_json::Value::as_array_mut)
        .context("추천 역할 목록이 없습니다")?;
    for role in roles {
        // Presentation and the optional prose writer do not select the role's
        // execution model. All model/effort/speed and tool constraints remain.
        let definition = role
            .get_mut("definition")
            .and_then(serde_json::Value::as_object_mut)
            .context("추천 역할 정의가 없습니다")?;
        definition.remove("symbol");
        definition.remove("conversation");
    }
    Ok(Some((instructions, input)))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleModelRecommendation {
    pub role: RoleRef,
    pub model: ModelId,
    pub effort: Effort,
    pub reason: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleModelRecommendations {
    pub roles: Vec<RoleModelRecommendation>,
}

#[derive(Serialize)]
pub struct RoleRecommendationPreview {
    pub revision: i64,
    pub roles: Vec<RoleModelRecommendation>,
}

impl Store {
    /// The chosen generator belongs only to this task, even on a fresh store
    /// whose Lead has no model. No saved role or crew is configured implicitly.
    pub fn create_role_recommendation_task(
        &mut self,
        workspace: &Path,
        model: ModelId,
        effort: Effort,
        catalog: &[ModelCapabilities],
    ) -> Result<Task> {
        let input = Input {
            roles: self.roles()?,
            catalog: catalog.to_vec(),
        };
        ensure!(!input.roles.is_empty(), "추천할 역할이 없습니다");
        let mut config = ExecutionConfig::recommended(
            TITLE,
            &[TeamRecommendation {
                target: RecommendationTarget::Team,
                model,
                effort,
            }],
            catalog,
        )?;
        config.roles.truncate(1);
        config.composition = CompositionKind::AdHoc;
        config.instructions = concat!(
            "Recommend a model and effort for EVERY role in the supplied JSON, using only its catalog. ",
            "Consider the role instructions and supported capabilities without assuming a provider ranking. ",
            "Explain the fit and uncertainty briefly in Korean; do not invent benchmarks or prices. ",
            "This is advice, not an evaluated recommendation table. Do not edit files, run commands, or delegate. ",
            "Use the normal Sitta decision protocol to complete with a model assessment. ",
            "The final response string must contain ONLY a JSON object of this exact shape: ",
            "{\"roles\":[{\"role\":{\"id\":1,\"revision\":1},\"model\":{\"provider\":\"...\",\"account\":\"...\",\"product\":\"...\",\"model\":\"...\"},",
            "\"effort\":{\"kind\":\"level\",\"value\":\"...\"},\"reason\":\"...\"}]}. ",
            "Copy each role reference and model identity exactly. For model_defined effort use {\"kind\":\"model_defined\"}. ",
            "Recommend values compatible with each role's existing speed. Never apply settings yourself."
        ).into();
        config.instructions.push_str(INPUT_MARKER);
        config
            .instructions
            .push_str(&serde_json::to_string(&input)?);
        let request = format!("{PREFIX}저장된 역할 지침과 연결된 모델 목록을 바탕으로 각 역할의 모델·effort와 추천 이유를 제안해 주세요. 설정은 결과를 확인한 뒤 직접 적용하겠습니다.");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let snapshot = crate::teams::insert(&tx, config)?;
        tx.execute(
            "UPDATE teams SET ad_hoc=1 WHERE id=?1",
            [snapshot.reference.id],
        )?;
        let task =
            crate::store::create_task_in(&tx, &self.path, &request, workspace, snapshot.reference)?;
        tx.commit()?;
        Ok(task)
    }

    /// Reopenable after app restart; only the accepted, completed response is a
    /// candidate. Streaming text, an unfinished decision and stale role revisions
    /// never become settings implicitly.
    pub fn role_recommendations(
        &self,
        task_id: i64,
        catalog: &[ModelCapabilities],
    ) -> Result<RoleRecommendationPreview> {
        let task = self.task(task_id)?;
        ensure!(
            task.state == TaskState::Completed,
            "추천 작업이 완료된 뒤 결과를 확인하세요"
        );
        let snapshot = self.execution_snapshot(task.team.context("추천 작업 구성이 없습니다")?)?;
        ensure!(
            snapshot.config.name == TITLE && snapshot.config.composition == CompositionKind::AdHoc,
            "역할 추천 작업이 아닙니다"
        );
        ensure!(task.request.starts_with(PREFIX), "추천 요청이 없습니다");
        let input: Input = serde_json::from_str(
            snapshot
                .config
                .instructions
                .split_once(INPUT_MARKER)
                .context("추천 요청 데이터가 없습니다")?
                .1,
        )?;
        let flow = self
            .workflow(task_id)?
            .context("추천 실행 기록이 없습니다")?;
        ensure!(flow.active.is_none(), "추천 실행 종료를 확인해야 합니다");
        ensure!(
            self.outstanding_messages(task_id)? == 0,
            "대기 중인 요청을 처리한 뒤 추천을 확인하세요"
        );
        let output: RoleModelRecommendations = serde_json::from_str(
            flow.last_response
                .as_deref()
                .context("추천 응답이 없습니다")?,
        )
        .context("추천 응답 형식이 올바르지 않습니다. 작업에서 수정을 요청하세요")?;
        validate_output(&input, &output, catalog)?;
        Ok(RoleRecommendationPreview {
            revision: flow.revision,
            roles: output.roles,
        })
    }

    pub fn apply_role_recommendation(
        &mut self,
        task_id: i64,
        revision: i64,
        role: RoleRef,
        catalog: &[ModelCapabilities],
    ) -> Result<RoleRevision> {
        let output = self.role_recommendations(task_id, catalog)?;
        ensure!(
            output.revision == revision,
            "추천 결과가 바뀌었습니다. 다시 확인하세요"
        );
        let choice = output
            .roles
            .iter()
            .find(|entry| entry.role == role)
            .context("이 역할의 추천이 없습니다")?;
        let current = self
            .roles()?
            .into_iter()
            .find(|entry| entry.reference == role)
            .context("역할 설정이 바뀌었습니다. 현재 설정을 확인하고 다시 추천하세요")?;
        let mut definition = current.definition;
        definition.model = Some(choice.model.clone());
        definition.effort = Some(choice.effort.clone());
        self.update_role_when(role, definition, catalog, |db| {
            ensure!(
                crate::store::task(db, task_id)?.state == TaskState::Completed,
                "추천 작업이 다시 실행 중입니다"
            );
            let (saved_revision, saved): (i64, String) = db.query_row(
                "SELECT revision,data FROM orchestrations WHERE task_id=?1",
                [task_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let flow: crate::orchestration::Workflow = serde_json::from_str(&saved)?;
            let pending = crate::messages::outstanding(db, task_id)?;
            ensure!(
                saved_revision == revision && flow.active.is_none() && pending == 0,
                "추천 결과가 바뀌었습니다. 다시 확인하세요"
            );
            Ok(())
        })
    }
}

fn validate_output(
    input: &Input,
    output: &RoleModelRecommendations,
    catalog: &[ModelCapabilities],
) -> Result<()> {
    ensure!(
        output.roles.len() == input.roles.len(),
        "모든 역할의 추천이 필요합니다"
    );
    for role in &input.roles {
        let choices: Vec<_> = output
            .roles
            .iter()
            .filter(|entry| entry.role == role.reference)
            .collect();
        ensure!(choices.len() == 1, "역할별로 추천이 하나씩 필요합니다");
        let choice = choices[0];
        ensure!(
            !choice.reason.trim().is_empty() && choice.reason.len() <= 4096,
            "추천 이유를 확인할 수 없습니다"
        );
        // Validate against both the prompt and current discovery, so a model
        // cannot introduce a newly connected account outside its input.
        for models in [&input.catalog[..], catalog] {
            crate::roles::model_execution(
                &choice.model,
                &ExecutionPreferences {
                    model: Preference::Fixed(choice.model.clone()),
                    effort: Preference::Fixed(choice.effort.clone()),
                    speed: role.definition.speed,
                },
                models,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommendations_reject_missing_duplicate_unknown_and_unsupported_choices() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(&root.path().join("tasks.sqlite"))?;
        let model = ModelId {
            provider: "fixture".into(),
            account: "subscription".into(),
            product: "cli".into(),
            model: "available".into(),
        };
        let catalog = vec![ModelCapabilities {
            model: model.clone(),
            effort: EffortSupport::Levels(vec!["high".into()]),
            speeds: vec![],
            unavailable_efforts: vec![],
            unavailable_speeds: vec![],
        }];
        let mut input = Input {
            roles: store.roles()?,
            catalog: catalog.clone(),
        };
        let valid: Vec<_> = input
            .roles
            .iter()
            .map(|role| RoleModelRecommendation {
                role: role.reference,
                model: model.clone(),
                effort: "high".into(),
                reason: "역할 지침과 지원 범위를 비교했습니다".into(),
            })
            .collect();
        validate_output(
            &input,
            &RoleModelRecommendations {
                roles: valid.clone(),
            },
            &catalog,
        )?;
        let mut missing = valid.clone();
        missing.pop();
        let mut duplicate = valid.clone();
        duplicate[1] = duplicate[0].clone();
        let mut unknown = valid.clone();
        unknown[0].model.account = "unseen".into();
        let mut unsupported = valid.clone();
        unsupported[0].effort = "invented".into();
        let mut stale = valid.clone();
        stale[0].role.revision += 1;
        for roles in [missing, duplicate, unknown, unsupported, stale] {
            assert!(
                validate_output(&input, &RoleModelRecommendations { roles }, &catalog).is_err()
            );
        }
        assert!(validate_output(
            &input,
            &RoleModelRecommendations {
                roles: valid.clone()
            },
            &[]
        )
        .is_err());
        input.roles[0].definition.speed = Speed::Fast;
        assert!(
            validate_output(&input, &RoleModelRecommendations { roles: valid }, &catalog).is_err()
        );
        assert!(serde_json::from_str::<RoleModelRecommendations>(
            r#"{"roles":[],"action":"apply"}"#
        )
        .is_err());
        Ok(())
    }
}

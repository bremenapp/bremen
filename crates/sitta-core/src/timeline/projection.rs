use super::*;
use serde::Serialize;
use serde_json::Value;

pub(crate) fn audit(
    db: &Connection,
    task_id: i64,
    attempt_id: Option<i64>,
    kind: &str,
    data: &impl Serialize,
) -> Result<()> {
    // Keep existing audit/tool/check records as the authority. The journal holds
    // small presentation records and references, never another full raw log.
    if !matches!(
        kind,
        "created"
            | "user_message"
            | "user_messages_applied"
            | "git_workspace_preparing"
            | "git_workspace_ready"
            | "admitted"
            | "ended"
            | "stop_requested"
            | "stop_reconciled"
            | "completed"
            | "user_cancelled"
            | "user_resumed"
            | "command_admitted"
            | "command_ended"
            | "command_process_transition"
            | "command_stop_requested"
            | "decision_accepted"
            | "conversation_response"
            | "decision_rejected"
            | "agent_tool"
            | "workspace_reconciled"
            | "publication"
            | "pull_request_observed"
            | "limit_question"
            | "quota_stop"
            | "limit_answered"
            | "task_model_changed"
    ) {
        return Ok(());
    }
    let raw = serde_json::to_value(data)?;
    let mut e = match kind {
        "quota_stop" => entry(TimelineKind::Waiting, "사용 한도에 도달해 응답 대기"),
        "limit_question" => {
            let question: crate::LimitQuestion = serde_json::from_value(raw.clone())?;
            let mut e = entry(TimelineKind::Waiting, "사용 한도 · 응답 필요");
            e.detail = question.text();
            e
        }
        "limit_answered" => {
            let choice: crate::LimitChoice = serde_json::from_value(raw.clone())?;
            entry(
                TimelineKind::Task,
                match choice {
                    crate::LimitChoice::ContinueTo100 => {
                        "이 작업만 현재 구간의 100%까지 계속하기로 했습니다"
                    }
                    crate::LimitChoice::Wait => "리셋까지 기다리기를 선택했습니다",
                    crate::LimitChoice::Switch { .. } => "다른 모델로 이어 가기를 선택했습니다",
                    crate::LimitChoice::Stop => "한도 질문에서 멈추기를 선택했습니다",
                },
            )
        }
        "task_model_changed" => {
            let change: crate::TaskModelChange = serde_json::from_value(raw.clone())?;
            let mut e = entry(TimelineKind::Handoff, "작업 모델 변경");
            e.payload = Some(TimelinePayload::TaskModelChanged);
            e.detail = format!(
                "{}: {} → {}. 시작 구성은 유지합니다.",
                change.role, change.previous.model, change.model.model
            );
            e
        }
        "user_message" => {
            let id = raw["id"].as_i64().context("missing message ID")?;
            let (text, request): (String, Option<String>) = db.query_row(
                "SELECT text,delivery_request FROM user_messages WHERE task_id=?1 AND id=?2",
                params![task_id, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let mut e = entry(TimelineKind::Task, "사용자 메시지");
            if let Some(request) = request {
                let request: crate::DeliveryRequest = serde_json::from_str(&request)?;
                e.text = "결과 반영 요청".into();
                e.payload = Some(TimelinePayload::DeliveryRequest {
                    intent: request.intent,
                });
            }
            e.detail = text;
            e.reference = Some(TimelineReference::Message(id));
            e
        }
        "user_messages_applied" => entry(TimelineKind::Task, "후속 메시지 반영"),
        "git_workspace_preparing" => {
            let mut e = entry(TimelineKind::Task, "작업 요청 · 작업 공간 준비");
            e.detail = store::task(db, task_id)?.request;
            e
        }
        "git_workspace_ready" => entry(TimelineKind::Task, "작업 공간 준비 완료"),
        "created" => {
            let mut e = entry(TimelineKind::Task, "작업 요청");
            e.detail = raw
                .get("request")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into();
            e
        }
        "admitted" => {
            let mut e = entry(TimelineKind::Assignment, "담당 에이전트 배정");
            if attempt_id
                .map(|id| source(db, id))
                .transpose()?
                .is_some_and(|s| s.provider == "google")
            {
                e.detail = "Gemini 사고 기록은 각 모델 응답이 끝난 뒤 표시합니다. 파일 작업의 진행 설명과 최종 응답도 표시합니다.".into();
            }
            e
        }
        "stop_requested" | "command_stop_requested" | "user_cancelled" => {
            entry(TimelineKind::Cleanup, "중단 요청 저장")
        }
        "user_resumed" => entry(TimelineKind::Task, "작업 재개"),
        "workspace_reconciled" => entry(TimelineKind::Task, "현재 파일 상태 확인"),
        "ended" => {
            let evidence: StopEvidence = serde_json::from_value(raw[1].clone())?;
            let mut e = entry(
                if evidence.confirmed() {
                    TimelineKind::Cleanup
                } else {
                    TimelineKind::Error
                },
                if evidence.confirmed() {
                    "실행 종료 확인"
                } else {
                    "쓰기 종료 확인 필요"
                },
            );
            let outcome: Outcome = serde_json::from_value(raw[0].clone())?;
            e.detail = match outcome {
                Outcome::Succeeded => "에이전트 실행이 정상 종료되었습니다.",
                Outcome::Failed => "에이전트 실행이 실패했습니다.",
                Outcome::Fallback => "다음 실행으로 이어가기 위해 현재 실행을 종료했습니다.",
                Outcome::Cancelled => "실행이 취소되었습니다.",
            }
            .into();
            if !evidence.confirmed() {
                e.detail.push_str(
                    " 파일 쓰기가 모두 멈췄는지 확인할 때까지 다음 실행을 시작할 수 없습니다.",
                );
            }
            e
        }
        "stop_reconciled" => {
            let evidence: StopEvidence = serde_json::from_value(raw.clone())?;
            entry(
                if evidence.confirmed() {
                    TimelineKind::Cleanup
                } else {
                    TimelineKind::Error
                },
                if evidence.confirmed() {
                    "종료 상태 재확인"
                } else {
                    "종료 확인 필요"
                },
            )
        }
        "completed" => {
            let mut e = entry(TimelineKind::Result, "작업 완료");
            e.reference = Some(TimelineReference::Verification(
                raw.as_i64().context("missing verification identity")?,
            ));
            e
        }
        "command_process_transition" => {
            let process: ProcessRecord = serde_json::from_value(raw.clone())?;
            if process.phase != ProcessPhase::Running {
                return Ok(());
            }
            let ProcessOwner::Command { command_id } = process.owner else {
                anyhow::bail!("invalid command process identity")
            };
            let run: CommandRun = store::decode(db.query_row(
                "SELECT data FROM commands WHERE id=?1",
                [command_id],
                |r| r.get(0),
            )?)?;
            let mut e = if run.publication.is_some() {
                entry(TimelineKind::Tool, "게시 명령 시작")
            } else {
                entry(TimelineKind::Check, "검사 시작")
            };
            e.reference = Some(TimelineReference::Command(command_id));
            e
        }
        "command_admitted" | "command_ended" => {
            let run: CommandRun = serde_json::from_value(raw.clone())?;
            let mut e = entry(
                if run.publication.is_some() {
                    TimelineKind::Tool
                } else {
                    TimelineKind::Check
                },
                if run.publication.is_some() {
                    if kind == "command_admitted" {
                        "게시 명령 준비"
                    } else if run.outcome == Some(Outcome::Succeeded)
                        && run.stop.as_ref().is_some_and(StopEvidence::confirmed)
                    {
                        "게시 명령 정상 종료"
                    } else {
                        "게시 명령 실패 또는 중단"
                    }
                } else if kind == "command_admitted" {
                    "검사 준비"
                } else if run.outcome == Some(Outcome::Succeeded)
                    && run.stop.as_ref().is_some_and(StopEvidence::confirmed)
                {
                    "검사 명령 정상 종료"
                } else {
                    "검사 실패 또는 중단"
                },
            );
            e.reference = Some(TimelineReference::Command(run.id));
            e.detail = run.request.program.to_string_lossy().into_owned();
            e
        }
        "pull_request_observed" => {
            let value: PullRequestObservation = serde_json::from_value(raw.clone())?;
            let mut e = entry(TimelineKind::Task, "PR 상태 확인");
            e.detail = format!("{} · {}", value.pr.state, value.pr.url);
            e.reference = Some(TimelineReference::Tool(value.tool_id));
            e
        }
        "publication" => {
            let value: GitPublication = serde_json::from_value(raw.clone())?;
            let mut e = if let Some(error) = &value.last_error {
                let mut e = entry(TimelineKind::Error, "게시 확인 필요");
                e.detail = error.clone();
                e
            } else if value.cancelled {
                entry(TimelineKind::Waiting, "게시 취소")
            } else if let Some(pr) = &value.pull_request {
                let mut e = entry(
                    TimelineKind::Result,
                    match pr.state.as_str() {
                        "merged" => "PR 머지 확인",
                        "closed" => "닫힌 PR 확인",
                        _ => "PR 게시 확인",
                    },
                );
                e.detail = pr.url.clone();
                e
            } else if let Some(commit) = &value.commit {
                let mut e = entry(TimelineKind::Tool, "게시 커밋 확인");
                e.detail = commit.clone();
                e
            } else {
                entry(TimelineKind::Tool, "게시 준비")
            };
            e.reference = Some(TimelineReference::Publication(value.id));
            e
        }
        "agent_tool" => {
            let run: AgentToolRun = serde_json::from_value(raw.clone())?;
            let label = match run.status {
                AgentToolStatus::Running => "실행 중",
                AgentToolStatus::Completed => "완료",
                AgentToolStatus::Failed => "실패",
                AgentToolStatus::Declined => "거절",
            };
            let mut e = entry(
                TimelineKind::Tool,
                format!(
                    "{} · {label}",
                    match run.tool {
                        AgentTool::Command { .. } => "명령",
                        AgentTool::FileChange { .. } => "파일 변경",
                        AgentTool::Subagent { .. } => "읽기 전용 하위 에이전트",
                    }
                ),
            );
            e.payload = Some(TimelinePayload::Tool {
                activity: ToolActivity {
                    turn_id: run.turn_id.clone(),
                    item_id: run.item_id.clone(),
                    status: run.status.clone(),
                    metadata: run
                        .display
                        .clone()
                        .unwrap_or_else(|| ToolMetadata::from_tool(&run.tool)),
                },
            });
            e.reference = Some(TimelineReference::Tool(run.id));
            e
        }
        "decision_rejected" => {
            let mut e = entry(
                TimelineKind::Error,
                if raw["repeated"].as_bool() == Some(true) {
                    "응답 오류 반복 · 후속 지시 대기"
                } else {
                    "응답 보완 요청 · 같은 담당 모델이 계속"
                },
            );
            e.detail = raw["reason"].as_str().unwrap_or_default().into();
            e
        }
        "conversation_response" => {
            let mut e = if let Some(question) = raw["question"].as_str() {
                entry(TimelineKind::Waiting, question)
            } else {
                entry(TimelineKind::Handoff, "Lead 대화 작성 완료")
            };
            if let Some(failure) = raw["failure"].as_str() {
                e.detail = format!("대화 호출 실패로 Lead 원문을 사용했습니다: {failure}");
            }
            e
        }
        "decision_accepted" => {
            let action = &raw["action"];
            match action["kind"].as_str() {
                Some("model") => {
                    let mut e = entry(
                        TimelineKind::Handoff,
                        if raw["continuing"].as_bool() == Some(true) {
                            "같은 에이전트가 계속 작업"
                        } else {
                            "다음 역할로 인계"
                        },
                    );
                    e.detail = format!(
                        "{} · {}",
                        action["request"]["role"].as_str().unwrap_or_default(),
                        action["request"]["reason"].as_str().unwrap_or_default()
                    );
                    e
                }
                Some("ask") => entry(
                    TimelineKind::Waiting,
                    if raw["response_pending"] == true {
                        "사용자 질문 문장 작성 중"
                    } else {
                        action["question"].as_str().unwrap_or("사용자 답변 대기")
                    },
                ),
                Some("publish") => entry(TimelineKind::Handoff, "검증된 결과의 PR 게시 요청 수락"),
                Some("reply") => entry(TimelineKind::Handoff, "완료 결과에 대한 답변 수락"),
                Some("check") => entry(TimelineKind::Handoff, "검사 실행 요청 수락"),
                Some("complete") => entry(
                    TimelineKind::Handoff,
                    "완료 판단 수락 · 최종 상태 확인 대기",
                ),
                _ => anyhow::bail!("unknown accepted timeline action"),
            }
        }
        _ => unreachable!(),
    };
    if let Some(id) = attempt_id {
        e.source = Some(source(db, id)?);
    }
    if let Some(s) = &e.source {
        if kind == "admitted" {
            e.payload = Some(TimelinePayload::Assignment {
                planned_work: presentation::assigned(db, task_id, &s.role)?,
            });
        } else if kind == "decision_accepted" {
            let action = &raw["action"];
            // Same-conversation continuation supersedes its contribution in
            // task_plan; presentation must not revive discarded evidence.
            let assessment = raw
                .get("contribution")
                .filter(|_| raw["continuing"] != true)
                .filter(|v| !v.is_null())
                .or_else(|| action.get("assessment"))
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            let end_reason = if action["kind"] == "ask" {
                AttemptEndReason::AwaitingResponse
            } else if assessment.is_some() {
                AttemptEndReason::Completed
            } else {
                AttemptEndReason::Continuing
            };
            let handoff =
                (action["kind"] == "model" && raw["continuing"] != true).then(|| RoleHandoff {
                    note_refs: serde_json::from_value(action["request"]["note_refs"].clone())
                        .unwrap_or_default(),
                    from: s.role.clone(),
                    to: action["request"]["role"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                    reason: action["request"]["reason"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                });
            e.payload = Some(TimelinePayload::Transition {
                end_reason,
                assessment,
                handoff,
                planned_work: presentation::assigned(db, task_id, &s.role)?,
            });
        } else if kind == "quota_stop" {
            e.payload = Some(TimelinePayload::Transition {
                end_reason: AttemptEndReason::AwaitingResponse,
                assessment: None,
                handoff: None,
                planned_work: presentation::assigned(db, task_id, &s.role)?,
            });
        } else if kind == "decision_rejected" {
            e.payload = Some(TimelinePayload::Transition {
                end_reason: if raw["repeated"] == true {
                    AttemptEndReason::AwaitingResponse
                } else {
                    AttemptEndReason::Error
                },
                assessment: None,
                handoff: None,
                planned_work: presentation::assigned(db, task_id, &s.role)?,
            });
        }
    }
    let response_source = e.source.clone();
    append(db, task_id, e)?;
    if (kind == "decision_accepted" && raw["response_pending"] != true)
        || kind == "conversation_response"
    {
        let legacy_answer = if raw["action"]["kind"] == "complete"
            && raw.get("response").is_none_or(Value::is_null)
        {
            let assessment: Assessment =
                serde_json::from_value(raw["action"]["assessment"].clone())?;
            Some(format!(
                "{}\n\n{}{}",
                assessment.summary,
                assessment.evidence,
                if assessment.limitations.is_empty() {
                    String::new()
                } else {
                    format!("\n\n미확인 범위: {}", assessment.limitations.join("; "))
                }
            ))
        } else {
            None
        };
        if let Some(response) = raw
            .get("response")
            .and_then(Value::as_str)
            .or(legacy_answer.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            // Split the response without clipping it. The common block identity
            // lets readers reconstruct a long answer as one display item.
            let seq: i64 = db.query_row(
                "SELECT seq FROM timeline_heads WHERE task_id=?1",
                [task_id],
                |r| r.get(0),
            )?;
            let mut remaining = response;
            let mut operation = crate::content::ContentOperation::Replace;
            loop {
                let (part, more) = clip(remaining, TEXT_LIMIT);
                remaining = &remaining[part.len()..];
                let mut answer = entry(TimelineKind::Answer, part);
                answer.source = response_source.clone();
                answer.stream = Some(TimelineStream {
                    started_ms: None,
                    ended_ms: None,
                    turn_id: format!("decision-{seq}"),
                    item_id: "response".into(),
                    part: 0,
                    operation,
                    status: if more {
                        crate::content::ContentStatus::Streaming
                    } else {
                        crate::content::ContentStatus::Complete
                    },
                });
                append(db, task_id, answer)?;
                if !more {
                    break;
                }
                operation = crate::content::ContentOperation::Append;
            }
        }
    }
    Ok(())
}

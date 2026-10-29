use super::*;
use crate::host::conversation_api::ConversationRequest;
use crate::host::Request;
use anyhow::{ensure, Context};
use app_core::conversations::ConversationSettings;
use app_core::Store;

fn call(host: &mut AppHost, request: Value) -> Result<Value> {
    host.dispatch(serde_json::from_value(
        json!({"op":"work", "request":request}),
    )?)
}

fn settings(provider: &str, product: &str, model: &str, instructions: &str) -> Value {
    json!({
        "model": {"provider":provider,"product":product,"account":"example-account","model":model},
        "billing":"Subscription", "instructions":instructions, "writes_workspace":true,
        "selection": {"preferences":{"model":{"mode":"auto"},"effort":{"mode":"auto"},"speed":"standard"},
        "effort":{"kind":"level","value":"high"},"reason":"User selected this model"}
    })
}

fn definition() -> Value {
    let gpt = settings(
        "openai",
        "codex",
        "gpt-example",
        "사용자가 맡긴 범위에서 구현하고 검증한다.",
    );
    let claude = settings(
        "anthropic",
        "claude-code",
        "claude-example",
        "사용자 흐름과 화면을 설계한다.",
    );
    json!({"name":"제품 개발 팀", "coordinator_role_id":"coordinate", "roles":[
        {"id":"coordinate","name":"조율","settings":gpt},
        {"id":"design","name":"Claude 디자인","settings":claude},
        {"id":"ui","name":"Claude 화면","settings":claude},
        {"id":"requirements","name":"GPT 요구사항","settings":gpt},
        {"id":"server","name":"GPT 서버","settings":gpt},
        {"id":"review","name":"GPT 리뷰","settings":gpt}
    ]})
}

fn fixture() -> Result<(tempfile::TempDir, AppHost, PathBuf)> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let host = AppHost::open(root.path())?;
    assert!(host.settings.runtime.clients.is_empty());
    Ok((root, host, workspace))
}

// Regenerate with BREMEN_EXPORT_WORK_CONTRACT=1 cargo test -p app-desktop --lib
// host::work_api::tests -- --test-threads=1. No CLI connection or model call.
// Only the temporary path is normalized. Every response comes from dispatch.
fn contract(name: &str, value: Value, root: &std::path::Path) -> Result<()> {
    let normalized = serde_json::to_string_pretty(&value)?
        .replace(
            root.canonicalize()?
                .to_str()
                .context("Fixture path must be UTF-8")?,
            "/example/app-data",
        )
        .replace(
            root.to_str().context("Fixture path must be UTF-8")?,
            "/example/app-data",
        )
        + "\n";
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src/host/work_api/fixtures")
        .join(format!("{name}.json"));
    if std::env::var_os("BREMEN_EXPORT_WORK_CONTRACT").is_some() {
        std::fs::write(&path, &normalized)?;
    }
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    assert_eq!(saved, serde_json::from_str::<Value>(&normalized)?);
    Ok(())
}

#[test]
fn coupon_task_records_and_decision_fixture_require_no_execution() -> Result<()> {
    let (root, mut host, workspace) = fixture()?;
    let team = call(
        &mut host,
        json!({"action":"create_team","definition":definition()}),
    )?;
    let task = call(
        &mut host,
        json!({"action":"create_task", "details":{"title":"결제 화면에 쿠폰 적용 기능 추가","goal":"쿠폰 입력·적용·해제를 결제 화면과 서버에 연결한다."}, "workspace":workspace, "team":{"id":team["team"]["id"],"revision":0}}),
    )?;
    let task_id = task["task"]["id"].as_i64().unwrap();
    let list = "- 요구사항과 할인 정책 확인\n- 쿠폰 입력·오류·적용 상태 디자인\n- 화면과 서버 구현을 함께 진행\n- 통합 검증과 리뷰";
    call(
        &mut host,
        json!({"action":"update_task_list","task_id":task_id,"revision":0,"body":list}),
    )?;
    let mut job_ids = Vec::new();
    for (role, purpose) in [
        ("requirements", "쿠폰 적용 요구사항 정리"),
        ("design", "쿠폰 입력과 할인 표시 디자인"),
        ("ui", "쿠폰 입력 컴포넌트 구현"),
        ("server", "할인 계산과 쿠폰 검증"),
        ("review", "화면·서버 통합 리뷰"),
    ] {
        let created = call(
            &mut host,
            json!({"action":"create_job","task_id":task_id,"role_id":role,"purpose":purpose}),
        )?;
        let id = created["job"]["id"].as_i64().unwrap();
        let updated = call(
            &mut host,
            json!({"action":"update_job","job_id":id,"revision":0,"purpose":purpose}),
        )?;
        assert_eq!(updated["execution"]["phase"], "idle");
        assert_eq!(updated["execution"]["active"], false);
        assert!(updated["execution"]["run"].is_null());
        job_ids.push(id);
    }
    let artifact = call(
        &mut host,
        json!({"action":"create_artifact","task_id":task_id,"job_id":job_ids[0],"title":"쿠폰 요구사항","media_type":"text/markdown","content":"# 쿠폰\n입력, 적용, 해제를 제공한다. 중복 할인 여부는 사용자 확인이 필요하다."}),
    )?;
    let before = call(&mut host, json!({"action":"read_task","task_id":task_id}))?;
    let source = call(
        &mut host,
        json!({"action":"create_source","task_id":task_id,"title":"할인 정책에 대한 사용자 답변","origin":{"kind":"snapshot","uri":null,"content":"중복 할인 불가"}}),
    )?;
    let decision = call(
        &mut host,
        json!({"action":"append_decision","task_id":task_id,"change":{"kind":"add","text":"중복 할인 불가"},"source":{"id":source["source"]["id"],"revision":source["source"]["revision"]}}),
    )?;
    let after = call(&mut host, json!({"action":"read_task","task_id":task_id}))?;
    assert_eq!(after["jobs"], before["jobs"]); // Recording a decision does not route it or change execution.
    assert_eq!(after["task_list"], before["task_list"]);
    let mut jobs = Vec::new();
    for id in job_ids {
        jobs.push(call(&mut host, json!({"action":"read_job","job_id":id}))?);
    }
    assert_eq!(host.conversations.active_count(), 0);
    assert_eq!(host.runtime.active_task_count(), 0);
    assert!(host.creation.is_none());
    contract(
        "coupon-task",
        json!({
            "scope":"Work records only; questions and reports are empty and all provider executions remain idle.",
            "team":team, "before_decision":before, "decision_response":decision,
            "after_decision":after, "job_responses":jobs, "artifact_response":artifact
        }),
        root.path(),
    )?;
    Ok(())
}

#[test]
fn standalone_conversation_promotion_fixture_keeps_original_records() -> Result<()> {
    let (root, mut host, workspace) = fixture()?;
    let settings: ConversationSettings = serde_json::from_value(settings(
        "openai",
        "codex",
        "gpt-example",
        "아이디어를 함께 검토한다.",
    ))?;
    let created = host.dispatch(Request::Conversation {
        request: ConversationRequest::Create {
            workspace: Some(workspace),
            settings,
        },
    })?;
    let id = created["conversation"]["id"].as_i64().unwrap();
    let standalone = host.dispatch(Request::Conversation {
        request: ConversationRequest::Send {
            conversation_id: id,
            client_id: "idea-1".into(),
            text: "쿠폰을 입력하는 위치를 어디에 두면 편할까요?".into(),
            source: None,
        },
    })?;
    let before = call(
        &mut host,
        json!({"action":"conversation_job","conversation_id":id}),
    )?;
    assert!(before["job"].is_null());
    let team = call(
        &mut host,
        json!({"action":"create_team","definition":definition()}),
    )?;
    let request = json!({"action":"promote_conversation","conversation_id":id,"details":{"title":"쿠폰 입력 흐름 개선","goal":"기존 대화의 아이디어를 바탕으로 쿠폰 입력 흐름을 설계한다."},"team":{"id":team["team"]["id"],"revision":0},"role_id":"requirements","purpose":"기존 대화에서 요구사항 구체화"});
    let promotion = call(&mut host, request.clone())?;
    assert!(call(&mut host, request).is_err());
    let after = host.dispatch(Request::Conversation {
        request: ConversationRequest::Read {
            conversation_id: id,
        },
    })?;
    assert_eq!(standalone, after);
    let membership = call(
        &mut host,
        json!({"action":"conversation_job","conversation_id":id}),
    )?;
    assert_eq!(
        membership["conversation_address"],
        before["conversation_address"]
    );
    assert_eq!(membership["job"]["conversation_id"], id);
    assert_eq!(host.store.work_tasks(None, 20)?.len(), 1);
    contract(
        "conversation-promotion",
        json!({"standalone_response":standalone,"membership_before":before,"promotion_response":promotion,"conversation_after":after,"membership_after":membership}),
        root.path(),
    )?;
    Ok(())
}

#[test]
fn data_api_enforces_revisions_and_retains_history_after_reopen() -> Result<()> {
    let (root, mut host, workspace) = fixture()?;
    let team = call(
        &mut host,
        json!({"action":"create_team","definition":definition()}),
    )?;
    let team_id = team["team"]["id"].as_i64().unwrap();
    let task = call(
        &mut host,
        json!({"action":"create_task","details":{"title":"Original","goal":"Original goal"},"workspace":workspace,"team":{"id":team_id,"revision":0}}),
    )?;
    let id = task["task"]["id"].as_i64().unwrap();
    let mut edited = definition();
    edited["name"] = json!("Edited saved team");
    call(
        &mut host,
        json!({"action":"update_team","team_id":team_id,"revision":0,"definition":edited}),
    )?;
    assert!(call(
        &mut host,
        json!({"action":"update_team","team_id":team_id,"revision":0,"definition":definition()})
    )
    .is_err());
    assert_eq!(
        call(&mut host, json!({"action":"read_task","task_id":id}))?["task"]["team"],
        team["team"]
    );
    let update = json!({"action":"update_task","task_id":id,"revision":0,"details":{"title":"Updated","goal":"Changed by the user"}});
    call(&mut host, update.clone())?;
    assert!(call(&mut host, update).is_err());
    let list = json!({"action":"update_task_list","task_id":id,"revision":0,"body":"An opaque list with no execution meaning"});
    call(&mut host, list.clone())?;
    assert!(call(&mut host, list).is_err());
    assert_eq!(
        call(
            &mut host,
            json!({"action":"read_task_list","task_id":id,"revision":0})
        )?["task_list"]["body"],
        ""
    );
    let source = call(
        &mut host,
        json!({"action":"create_source","task_id":id,"title":"Source","origin":{"kind":"snapshot","content":"v1"}}),
    )?;
    let source_id = source["source"]["id"].as_i64().unwrap();
    let source_update = json!({"action":"update_source","source_id":source_id,"revision":0,"title":"Revised source","origin":{"kind":"snapshot","content":"v2"}});
    call(&mut host, source_update.clone())?;
    assert!(call(&mut host, source_update).is_err());
    assert_eq!(
        call(
            &mut host,
            json!({"action":"read_source","source_id":source_id,"revision":0})
        )?,
        source
    );
    let added = call(
        &mut host,
        json!({"action":"append_decision","task_id":id,"change":{"kind":"add","text":"First"}}),
    )?;
    let amended = call(
        &mut host,
        json!({"action":"append_decision","task_id":id,"change":{"kind":"amend","decision_id":added["decision"]["id"],"text":"Second"}}),
    )?;
    call(
        &mut host,
        json!({"action":"append_decision","task_id":id,"change":{"kind":"cancel","decision_id":amended["decision"]["id"]}}),
    )?;
    assert_eq!(
        call(
            &mut host,
            json!({"action":"read_decision","decision_id":added["decision"]["id"]})
        )?,
        added
    );
    let a = call(
        &mut host,
        json!({"action":"create_artifact","task_id":id,"title":"Draft","media_type":"text/plain","content":"v1"}),
    )?;
    let artifact_id = a["artifact"]["id"].as_i64().unwrap();
    let update = json!({"action":"update_artifact","artifact_id":artifact_id,"version":1,"media_type":"text/plain","content":"v2"});
    call(&mut host, update.clone())?;
    assert!(call(&mut host, update).is_err());
    assert_eq!(
        call(
            &mut host,
            json!({"action":"read_artifact","artifact_id":artifact_id,"version":1})
        )?["version"],
        a["version"]
    );
    assert!(serde_json::from_value::<Request>(json!({"op":"work","request":{"action":"update_task_list","task_id":id,"revision":1,"body":"x","start":true}})).is_err());
    let snapshot = call(&mut host, json!({"action":"read_task","task_id":id}))?;
    host.dispatch(Request::Shutdown {})?;
    assert_eq!(
        call(&mut host, json!({"action":"read_task","task_id":id}))?,
        snapshot
    );
    assert!(call(&mut host, json!({"action":"update_task_list","task_id":id,"revision":1,"body":"blocked during shutdown"})).is_err());
    drop(host);
    let mut host = AppHost::open(root.path())?;
    assert_eq!(
        call(&mut host, json!({"action":"read_task","task_id":id}))?,
        snapshot
    );
    assert_eq!(
        call(&mut host, json!({"action":"list_teams"}))?["teams"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        call(&mut host, json!({"action":"list_tasks","limit":10}))?["tasks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let store = Store::open(&root.path().join("tasks.sqlite"))?;
    ensure!(
        store.conversations()?.is_empty(),
        "Data edits must not create executions or conversations"
    );
    Ok(())
}

#[test]
fn explicit_task_team_changes_preserve_existing_jobs_and_versions() -> Result<()> {
    let (root, mut host, workspace) = fixture()?;
    let team = call(
        &mut host,
        json!({"action":"create_team","definition":definition()}),
    )?;
    let team_id = team["team"]["id"].as_i64().unwrap();
    let created = call(
        &mut host,
        json!({"action":"create_task","details":{"title":"Checkout","goal":"Add coupons"},"workspace":workspace,"team":{"id":team_id,"revision":0}}),
    )?;
    let task_id = created["task"]["id"].as_i64().unwrap();
    let original_job = call(
        &mut host,
        json!({"action":"create_job","task_id":task_id,"role_id":"server","purpose":"Implement validation"}),
    )?;
    let mut definition = definition();
    definition["roles"][4]["settings"]["model"]["model"] = json!("changed-model");
    let edited = call(
        &mut host,
        json!({"action":"update_team","team_id":team_id,"revision":0,"definition":definition}),
    )?;
    assert_eq!(
        call(&mut host, json!({"action":"read_task","task_id":task_id}))?["task"]["team"],
        team["team"]
    );
    let update = json!({"action":"update_task_team","task_id":task_id,"revision":0,"team":{"id":team_id,"revision":1}});
    let changed = call(&mut host, update.clone())?;
    assert_eq!(changed["task"]["team"], edited["team"]);
    assert_eq!(changed["task"]["revision"], 1);
    assert_eq!(changed["task"]["team_revision"], 1);
    assert!(call(&mut host, update).is_err());
    assert!(call(&mut host, json!({"action":"update_task_team","task_id":task_id,"revision":1,"team":{"id":team_id,"revision":0}})).is_err());
    assert_eq!(
        call(
            &mut host,
            json!({"action":"read_job","job_id":original_job["job"]["id"]})
        )?,
        original_job
    );
    let next = call(
        &mut host,
        json!({"action":"create_job","task_id":task_id,"role_id":"server","purpose":"Continue validation"}),
    )?;
    assert_eq!(
        next["conversation"]["settings"]["model"]["model"],
        "changed-model"
    );
    assert!(!next["execution"]["active"].as_bool().unwrap());
    drop(host);
    let mut host = AppHost::open(root.path())?;
    let old = call(
        &mut host,
        json!({"action":"read_task_team","task_id":task_id,"revision":0}),
    )?;
    assert_eq!(old["task_team"]["team"], team["team"]);
    let current = call(
        &mut host,
        json!({"action":"read_task_team","task_id":task_id}),
    )?;
    assert_eq!(current["task_team"]["team"], edited["team"]);
    assert_eq!(current["task_team"]["revision"], 1);
    assert_eq!(host.conversations.active_count(), 0);
    Ok(())
}

#[test]
fn question_api_closes_migrated_question_and_links_an_explicit_decision() -> Result<()> {
    let (root, mut host, workspace) = fixture()?;
    let team = call(
        &mut host,
        json!({"action":"create_team","definition":definition()}),
    )?;
    let task = call(
        &mut host,
        json!({"action":"create_task","details":{"title":"Coupons","goal":"Add coupons"},"workspace":workspace,"team":{"id":team["team"]["id"],"revision":0}}),
    )?;
    let task_id = task["task"]["id"].as_i64().unwrap();
    let job = call(
        &mut host,
        json!({"action":"create_job","task_id":task_id,"role_id":"server","purpose":"Implement coupons"}),
    )?;
    let job_id = job["job"]["id"].as_i64().unwrap();
    assert!(call(&mut host,json!({"action":"update_job","job_id":job_id,"revision":0,"purpose":"Implement","progress":{"status":"in_progress"}})).is_err());
    // Seed the previous persisted format to exercise its real migration and host
    // response without misrepresenting a local edit as a model-authored question.
    let db = rusqlite::Connection::open(root.path().join("tasks.sqlite"))?;
    db.execute("UPDATE work_jobs SET data=json_set(data,'$.progress',json(?1)) WHERE id=?2",rusqlite::params![json!({"status":"waiting_for_input","question":"다른 할인과 쿠폰을 함께 적용할 수 있나요?"}).to_string(),job_id])?;
    drop(db);
    drop(host);
    let mut host = AppHost::open(root.path())?;
    let pending = call(&mut host, json!({"action":"read_job","job_id":job_id}))?;
    let question_id = pending["questions"][0]["id"].as_i64().unwrap();
    let answer_request = json!({"action":"answer_question","question_id":question_id,"answer":{"text":"아니요. 중복 할인은 허용하지 않습니다.","decision_id":null}});
    let answered = call(&mut host, answer_request.clone())?;
    assert_eq!(call(&mut host, answer_request.clone())?, answered);
    let decision = call(
        &mut host,
        json!({"action":"append_decision","task_id":task_id,"change":{"kind":"add","text":"중복 할인 불가"}}),
    )?;
    let link_request = json!({"action":"link_question_decision","question_id":question_id,"decision_id":decision["decision"]["id"]});
    let linked = call(&mut host, link_request.clone())?;
    assert_eq!(
        call(
            &mut host,
            json!({"action":"read_question","question_id":question_id})
        )?,
        linked
    );
    let after = call(&mut host, json!({"action":"read_job","job_id":job_id}))?;
    assert_eq!(pending["execution"], after["execution"]);
    assert_eq!(host.conversations.active_count(), 0);
    contract(
        "question-answer",
        json!({"scope":"Question migrated from an old user record; no model execution or automatic answer delivery.","before":pending,"answer_request":answer_request,"answer_response":answered,"decision_response":decision,"link_request":link_request,"linked_response":linked,"after":after}),
        root.path(),
    )?;
    drop(host);
    let mut host = AppHost::open(root.path())?;
    assert_eq!(
        call(
            &mut host,
            json!({"action":"read_question","question_id":question_id})
        )?,
        linked
    );
    Ok(())
}

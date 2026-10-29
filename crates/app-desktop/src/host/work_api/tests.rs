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

// Seed a saved user-authored question without starting a provider. The host
// answer path remains real; production model questions use authenticated tools.
fn saved_question(host: &AppHost, root: &std::path::Path, job_id: i64, text: &str) -> Result<i64> {
    let job = host.store.work_job(job_id)?;
    let mut db = rusqlite::Connection::open(root.join("tasks.sqlite"))?;
    let tx = db.transaction()?;
    tx.execute(
        "INSERT INTO work_questions(task_id,job_id,data) VALUES(?1,?2,'{}')",
        rusqlite::params![job.task_id, job.id],
    )?;
    let id = tx.last_insert_rowid();
    let question = app_core::work::Question {
        id,
        address: format!("bremen://questions/{id}"),
        task_id: job.task_id,
        job_id: job.id,
        author: app_core::work::RecordAuthor::LegacyUser,
        text: text.into(),
        answer: None,
    };
    tx.execute(
        "UPDATE work_questions SET data=?2 WHERE id=?1",
        rusqlite::params![id, serde_json::to_string(&question)?],
    )?;
    tx.commit()?;
    Ok(id)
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
    let mut job_ids = Vec::new();
    let mut items = Vec::new();
    for (index, (role, purpose)) in [
        ("requirements", "쿠폰 적용 요구사항 정리"),
        ("design", "쿠폰 입력과 할인 표시 디자인"),
        ("ui", "쿠폰 입력 컴포넌트 구현"),
        ("server", "할인 계산과 쿠폰 검증"),
        ("review", "화면·서버 통합 리뷰"),
    ]
    .into_iter()
    .enumerate()
    {
        let created = call(
            &mut host,
            json!({"action":"create_job","task_id":task_id,"role_id":role,"purpose":purpose}),
        )?;
        let id = created["job"]["id"].as_i64().unwrap();
        assert_eq!(created["execution"]["phase"], "idle");
        assert!(created["execution"]["run"].is_null());
        job_ids.push(id);
        items.push(json!({"id":role,"text":purpose,"job_ids":[id],"done":index==0}));
    }
    call(
        &mut host,
        json!({"action":"update_task_list","task_id":task_id,"revision":0,"items":items}),
    )?;
    let artifact = call(
        &mut host,
        json!({"action":"create_artifact","task_id":task_id,"job_id":job_ids[0],"title":"쿠폰 요구사항","media_type":"text/markdown","content":"# 쿠폰\n입력, 적용, 해제를 제공한다. 중복 할인 여부는 사용자 확인이 필요하다."}),
    )?;
    let question_id = saved_question(
        &host,
        root.path(),
        job_ids[3],
        "다른 할인과 쿠폰 할인을 함께 적용할 수 있나요?",
    )?;
    let before = call(&mut host, json!({"action":"read_task","task_id":task_id}))?;
    let waiting_before = call(&mut host, json!({"action":"list_waiting"}))?;
    assert_eq!(waiting_before["waiting"].as_array().unwrap().len(), 1);
    assert_eq!(waiting_before["waiting"][0]["scope"]["job_id"], job_ids[3]);
    let answer_request =
        json!({"action":"answer_question","question_id":question_id,"text":"중복 할인 불가"});
    let answer = call(&mut host, answer_request.clone())?;
    assert_eq!(call(&mut host, answer_request.clone())?, answer);
    let decision = call(
        &mut host,
        json!({"action":"read_decision","decision_id":answer["question"]["answer"]["decision_id"]}),
    )?;
    assert_eq!(decision["decision"]["change"]["text"], "중복 할인 불가");
    let after = call(&mut host, json!({"action":"read_task","task_id":task_id}))?;
    let effective = call(
        &mut host,
        json!({"action":"list_decisions","task_id":task_id}),
    )?;
    assert_eq!(effective["decisions"], after["decisions"]);
    assert_eq!(effective["decisions"].as_array().unwrap().len(), 1);
    let waiting_after = call(&mut host, json!({"action":"list_waiting"}))?;
    assert_eq!(waiting_after["waiting"], json!([]));
    assert_eq!(after["jobs"], before["jobs"]);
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
            "scope":"Saved question fixture and explicit user completion marks; no provider execution. Answering atomically creates the decision and removes the question from waiting.",
            "team":team,"before_answer":before,"waiting_before":waiting_before,"answer_request":answer_request,"answer_response":answer,
            "decision_response":decision,"after_answer":after,"waiting_after":waiting_after,"effective_decisions":effective,"job_responses":jobs,"artifact_response":artifact,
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
    let list = json!({"action":"update_task_list","task_id":id,"revision":0,"items":[{"id":"one","text":"An item with no execution meaning","job_ids":[],"done":false}]});
    call(&mut host, list.clone())?;
    assert!(call(&mut host, list).is_err());
    assert_eq!(
        call(
            &mut host,
            json!({"action":"read_task_list","task_id":id,"revision":0})
        )?["task_list"]["items"],
        json!([])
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
    assert!(serde_json::from_value::<Request>(json!({"op":"work","request":{"action":"update_task_list","task_id":id,"revision":1,"items":[],"start":true}})).is_err());
    let snapshot = call(&mut host, json!({"action":"read_task","task_id":id}))?;
    host.dispatch(Request::Shutdown {})?;
    assert_eq!(
        call(&mut host, json!({"action":"read_task","task_id":id}))?,
        snapshot
    );
    assert!(call(
        &mut host,
        json!({"action":"update_task_list","task_id":id,"revision":1,"items":[]})
    )
    .is_err());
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
fn question_api_creates_a_decision_and_rejects_the_removed_link_request() -> Result<()> {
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
    let question_id = saved_question(
        &host,
        root.path(),
        job_id,
        "다른 할인과 쿠폰을 함께 적용할 수 있나요?",
    )?;
    let pending = call(&mut host, json!({"action":"read_job","job_id":job_id}))?;
    let answer_request =
        json!({"action":"answer_question","question_id":question_id,"text":"중복 할인 불가"});
    let answered = call(&mut host, answer_request.clone())?;
    assert_eq!(call(&mut host, answer_request.clone())?, answered);
    let decision_id = answered["question"]["answer"]["decision_id"]
        .as_i64()
        .unwrap();
    let decision = call(
        &mut host,
        json!({"action":"read_decision","decision_id":decision_id}),
    )?;
    assert!(call(&mut host,json!({"action":"link_question_decision","question_id":question_id,"decision_id":decision_id})).is_err());
    let after = call(&mut host, json!({"action":"read_job","job_id":job_id}))?;
    assert_eq!(pending["execution"], after["execution"]);
    assert_eq!(host.conversations.active_count(), 0);
    contract(
        "question-answer",
        json!({"scope":"Saved question fixture; the user answer creates one decision without model execution or automatic answer delivery.","before":pending,"answer_request":answer_request,"answer_response":answered,"decision_response":decision,"after":after}),
        root.path(),
    )?;
    drop(host);
    let mut host = AppHost::open(root.path())?;
    assert_eq!(
        call(
            &mut host,
            json!({"action":"read_question","question_id":question_id})
        )?,
        answered
    );
    Ok(())
}

#[test]
fn waiting_combines_all_tasks_and_live_approval_locations_without_starting_models() -> Result<()> {
    let (root, mut host, workspace) = fixture()?;
    let team = call(
        &mut host,
        json!({"action":"create_team","definition":definition()}),
    )?;
    let mut jobs = Vec::new();
    let mut question_ids = Vec::new();
    for title in ["Checkout", "Catalog"] {
        let task = call(
            &mut host,
            json!({"action":"create_task","details":{"title":title,"goal":"Make a change"},"workspace":workspace,"team":{"id":team["team"]["id"],"revision":0}}),
        )?;
        let job = call(
            &mut host,
            json!({"action":"create_job","task_id":task["task"]["id"],"role_id":"server","purpose":"Implement"}),
        )?;
        question_ids.push(saved_question(
            &host,
            root.path(),
            job["job"]["id"].as_i64().unwrap(),
            "Choose?",
        )?);
        jobs.push(job);
    }
    let standalone = host.dispatch(Request::Conversation {
        request: ConversationRequest::Create {
            workspace: Some(workspace),
            settings: serde_json::from_value(definition()["roles"][0]["settings"].clone())?,
        },
    })?;
    let conversation = standalone["conversation"]["id"].as_i64().unwrap();
    let waiting = call(&mut host, json!({"action":"list_waiting"}))?;
    assert_eq!(waiting["waiting"].as_array().unwrap().len(), 2);
    let permission = |receipt: &str| app_core::conversations::ConversationPermission {
        receipt: receipt.into(),
        run_id: 42,
        kind: "codex_approval",
        detail: json!({"method":"item/commandExecution/requestApproval"}),
        answering: false,
    };
    // Core runtime tests separately verify the live-only/answering filter.
    // These typed inputs test location mapping without creating an execution.
    let combined = serde_json::to_value(super::super::waiting_item::collect(
        &host.store,
        vec![
            (
                jobs[0]["job"]["conversation_id"].as_i64().unwrap(),
                permission("job-approval"),
            ),
            (conversation, permission("standalone-approval")),
        ],
    )?)?;
    assert_eq!(combined.as_array().unwrap().len(), 4);
    assert_eq!(combined[2]["kind"], "approval");
    assert_eq!(combined[2]["scope"]["task_id"], jobs[0]["job"]["task_id"]);
    assert_eq!(combined[2]["scope"]["job_id"], jobs[0]["job"]["id"]);
    assert!(combined[3]["scope"]["task_id"].is_null());
    assert!(combined[3]["scope"]["job_id"].is_null());
    assert_eq!(combined[3]["scope"]["conversation_id"], conversation);
    assert_ne!(combined[2]["id"], combined[3]["id"]);
    call(
        &mut host,
        json!({"action":"answer_question","question_id":question_ids[0],"text":"Use the existing policy"}),
    )?;
    let after = call(&mut host, json!({"action":"list_waiting"}))?;
    assert_eq!(after["waiting"].as_array().unwrap().len(), 1);
    assert_eq!(after["waiting"][0]["question"]["id"], question_ids[1]);
    host.dispatch(Request::Shutdown {})?;
    assert_eq!(call(&mut host, json!({"action":"list_waiting"}))?, after);
    drop(host);
    let mut host = AppHost::open(root.path())?;
    assert_eq!(call(&mut host, json!({"action":"list_waiting"}))?, after);
    assert_eq!(host.conversations.active_count(), 0);
    for conversation in host.store.conversations()? {
        assert!(host.store.conversation_attempt(conversation.id)?.is_none());
    }
    Ok(())
}

#[test]
fn decision_queries_return_current_records_and_complete_correction_history() -> Result<()> {
    let (_root, mut host, workspace) = fixture()?;
    let team = call(
        &mut host,
        json!({"action":"create_team","definition":definition()}),
    )?;
    let task = call(
        &mut host,
        json!({"action":"create_task","details":{"title":"Checkout","goal":"Add coupons"},"workspace":workspace,"team":{"id":team["team"]["id"],"revision":0}}),
    )?;
    let task_id = task["task"]["id"].as_i64().unwrap();
    let first = call(
        &mut host,
        json!({"action":"append_decision","task_id":task_id,"change":{"kind":"add","text":"No discounts"}}),
    )?;
    let amended = call(
        &mut host,
        json!({"action":"append_decision","task_id":task_id,"change":{"kind":"amend","decision_id":first["decision"]["id"],"text":"Allow shipping discounts"}}),
    )?;
    let effective = call(
        &mut host,
        json!({"action":"list_decisions","task_id":task_id}),
    )?;
    assert_eq!(
        effective["decisions"][0]["root_id"],
        first["decision"]["id"]
    );
    assert_eq!(
        effective["decisions"][0]["current_id"],
        amended["decision"]["id"]
    );
    assert_eq!(
        effective["decisions"][0]["entries"],
        json!([first["decision"], amended["decision"]])
    );
    let canceled = call(
        &mut host,
        json!({"action":"append_decision","task_id":task_id,"change":{"kind":"cancel","decision_id":amended["decision"]["id"],"reason":"Replace this policy"}}),
    )?;
    assert_eq!(
        call(
            &mut host,
            json!({"action":"list_decisions","task_id":task_id})
        )?["decisions"],
        json!([])
    );
    let all = call(
        &mut host,
        json!({"action":"list_decisions","task_id":task_id,"include_inactive":true}),
    )?;
    assert_eq!(all["decisions"].as_array().unwrap().len(), 1);
    assert!(all["decisions"][0]["current_id"].is_null());
    assert_eq!(all["decisions"][0]["entries"][2], canceled["decision"]);
    for id in [
        first["decision"]["id"].clone(),
        amended["decision"]["id"].clone(),
        canceled["decision"]["id"].clone(),
    ] {
        assert_eq!(
            call(
                &mut host,
                json!({"action":"read_decision_history","decision_id":id})
            )?["decision_history"],
            all["decisions"][0]
        );
    }
    for _ in 0..2 {
        call(
            &mut host,
            json!({"action":"append_decision","task_id":task_id,"change":{"kind":"add","text":"Identical text does not merge separate decisions"}}),
        )?;
    }
    assert_eq!(
        call(
            &mut host,
            json!({"action":"list_decisions","task_id":task_id})
        )?["decisions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(host.conversations.active_count(), 0);
    assert!(host.store.conversations()?.is_empty());
    Ok(())
}

#[test]
fn failed_job_dispatch_retains_the_request_without_retrying_or_creating_another_job() -> Result<()>
{
    let (_root, mut host, workspace) = fixture()?;
    let team = call(
        &mut host,
        json!({"action":"create_team","definition":definition()}),
    )?;
    let task = call(
        &mut host,
        json!({"action":"create_task","details":{"title":"Coupons","goal":"Add coupons"},"workspace":workspace,"team":{"id":team["team"]["id"],"revision":0}}),
    )?;
    let request = json!({"action":"start_job","task_id":task["task"]["id"],"request_id":"first-start","role_id":"server","purpose":"Implement coupons"});
    let failed = call(&mut host, request.clone())?;
    assert!(failed["start"]["dispatch_error"]
        .as_str()
        .unwrap()
        .contains("Connect the selected model"));
    let repeated = call(&mut host, request)?;
    assert_eq!(repeated, failed);
    assert_eq!(
        host.store
            .work_jobs(task["task"]["id"].as_i64().unwrap())?
            .len(),
        1
    );
    assert_eq!(host.conversations.active_count(), 0);
    assert!(host
        .store
        .conversation_attempt(failed["job"]["conversation_id"].as_i64().unwrap())?
        .is_none());
    host.dispatch(Request::Shutdown {})?;
    assert!(call(
        &mut host,
        json!({"action":"resume_job","job_id":failed["job"]["id"]})
    )
    .is_err());
    Ok(())
}

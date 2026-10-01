use super::*;
use std::{fs, os::unix::fs::PermissionsExt, thread};
use tempfile::TempDir;

// A protocol peer, not a model substitute. It exercises the product adapter's
// framing, admission, storage and cleanup through actual child-process pipes.
const SERVER: &str = r#"#!/usr/bin/python3
import json, os, sys, time, sqlite3, hashlib
from pathlib import Path
root = Path(__file__).parent
thread_id = 'fixture-thread'
turn = None
count = 0
status = 'idle'
def mode():
    p = root / 'mode'
    return p.read_text() if p.exists() else ''
def send(v): print(json.dumps(v), flush=True)
def reply(i, v): send({'id':i, 'result':v})
def notify(method, params): send({'method':method, 'params':params})
def usage(n, tid=None):
    notify('thread/tokenUsage/updated', {'threadId':thread_id, 'turnId':tid or turn,
      'tokenUsage':{'total':{'inputTokens':n,'outputTokens':n//10,'cachedInputTokens':n//5,'reasoningOutputTokens':n//20,'totalTokens':n+n//10},'last':{}}})
def complete(state):
    global status
    status = 'idle'
    notify('turn/completed', {'threadId':thread_id,'turn':{'id':turn,'status':state,'items':[]}})
features = {}
for i, arg in enumerate(sys.argv[:-1]):
    if arg == '--disable': features[sys.argv[i+1]] = False
    if arg == '--enable': features[sys.argv[i+1]] = True
mcp_disabled = 'mcp_servers.fixture.enabled=false' in sys.argv
for line in sys.stdin:
    message = json.loads(line)
    if 'method' not in message:
        if message.get('id') == 'file-request':
            (root/'file-result').write_text(json.dumps(message['result']))
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'dynamicToolCall','id':'file-request','tool':'sitta_write_file'}})
            if mode() != 'no-usage':
                usage(count*100)
                usage(count*100)
            usage(900000, 'stale-turn')
            notify('item/completed', {'threadId':thread_id,'turnId':turn,'item':{'type':'agentMessage','id':'answer-'+turn,'text':'done','phase':'final_answer'}})
            complete('completed')
            if mode() == 'early-events': reply(start_request_id, {'turn':{'id':turn,'status':'completed','items':[]}})
        continue
    method = message['method']; p = message.get('params',{}); i = message.get('id')
    if method == 'initialized': continue
    if mode() == 'stderr': sys.stderr.write('x'*200000); sys.stderr.flush()
    if method == 'initialize': reply(i, {'userAgent':'fixture'})
    elif method == 'account/read':
        reply(i, {'account':{'type':'apiKey' if mode()=='apikey' else 'chatgpt','planType':'pro','email':'unused@example.test'},'workspaceRouting':{'chatgptAccountId':'account-fixture'}})
    elif method == 'account/rateLimits/read':
        if mode() == 'cancel-before-submit':
            (root/'quota-ready').touch()
            while not (root/'quota-release').exists(): time.sleep(.001)
        bucket = {'limitId':'codex','primary':{'usedPercent':90 if mode()=='quota-high' else 10,'windowDurationMins':300,'resetsAt':int(time.time())+3600},'secondary':{'usedPercent':20,'windowDurationMins':10080,'resetsAt':int(time.time())+604800}}
        if mode() == 'missing-reset': bucket['primary']['resetsAt'] = None
        reply(i, {'accountId':'wrong' if mode()=='wrong-account' else 'account-fixture','ordinaryUsageAllowed':True,'rateLimits':bucket,'rateLimitsByLimitId':{'codex':bucket}})
    elif method == 'model/list':
        reply(i, {'data':[{'model':'fixture-model','defaultReasoningEffort':'low','supportedReasoningEfforts':[{'reasoningEffort':'low'}]}],'nextCursor':None})
    elif method == 'config/read':
        reply(i, {'config':{'features':features,'mcp_servers':{'fixture':{'enabled':not mcp_disabled}},'notify':[] if 'notify=[]' in sys.argv else ['unexpected-command']}})
    elif method == 'thread/start':
        (root/'thread-params').write_text(json.dumps(p))
        t = {'id':thread_id,'cliVersion':'0.158.0' if mode()=='old-version' else '0.159.0'}
        notify('thread/started', {'thread':t})
        reply(i, {'thread':t,'model':p['model'],'modelProvider':'openai','cwd':p['cwd'],
          'sandbox':{'type':'workspaceWrite' if p['sandbox']=='workspace-write' else 'readOnly','networkAccess':False,'writableRoots':[]}})
    elif method == 'turn/start':
        count += 1; turn = 'turn-'+str(count); status = 'active'; start_request_id = i
        with open(root/'turn-requests','a') as f: f.write(turn+'\n')
        notify('turn/started', {'threadId':thread_id,'turn':{'id':turn,'status':'inProgress','items':[]}})
        if mode() != 'early-events': reply(i, {'turn':{'id':turn,'status':'inProgress','items':[]}})
        if count == 2 and mode() in ['stale-start','stale-completed','foreign-start']:
            notify('item/completed' if mode()=='stale-completed' else 'item/started', {
              'threadId':'unexpected-thread' if mode()=='foreign-start' else thread_id,
              'turnId':'turn-1','item':{'type':'mcpToolCall' if mode()=='stale-completed' else 'commandExecution','id':'unsafe-old-item'}})
            complete('completed')
            continue
        if mode() == 'malformed': print('{not json', flush=True); continue
        if mode() == 'oversized': print('x'*(4*1024*1024+1), flush=True); continue
        if mode() in ['command','native-file']:
            notify('item/started', {'threadId':thread_id,'turnId':turn,'item':{'type':'commandExecution' if mode()=='command' else 'fileChange','id':'unsafe-command'}})
            continue
        if mode() == 'quota-event':
            notify('account/rateLimits/updated', {'rateLimits':{'limitId':'codex','primary':{'usedPercent':90,'windowDurationMins':300,'resetsAt':int(time.time())+3600},'secondary':{'usedPercent':20,'windowDurationMins':10080,'resetsAt':int(time.time())+604800}}})
            continue
        if mode() == 'empty-quota-event':
            notify('account/rateLimits/updated', {'rateLimits':{'limitId':'unmapped-product','primary':None,'secondary':None}})
            continue
        if mode() == 'hold': usage(100); continue
        if mode() == 'request': send({'id':'server-request','method':'item/permissions/requestApproval','params':{'threadId':thread_id,'turnId':turn}})
        notify('turn/plan/updated', {'threadId':thread_id,'turnId':turn,'plan':[{'step':'Change fixture file','status':'completed'}]})
        path = Path('owned.txt' if mode()=='file-tool' else 'result.txt')
        expected = hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else None
        notify('item/started', {'threadId':thread_id,'turnId':turn,'item':{'type':'dynamicToolCall','id':'file-request','tool':'sitta_write_file'}})
        send({'id':'file-request','method':'item/tool/call','params':{'threadId':thread_id,'turnId':turn,'callId':'file-request','tool':'sitta_write_file','arguments':{'path':str(path),'content':'product tool' if mode()=='file-tool' else str(count),'expected_sha256':expected}}})
    elif method == 'turn/interrupt':
        db = sqlite3.connect(root/'tasks.sqlite')
        saved = json.loads(db.execute('SELECT data FROM attempts ORDER BY id DESC LIMIT 1').fetchone()[0])
        (root/'cancel-observed').write_text(str(saved['stop_requested']))
        reply(i,{})
        complete('interrupted')
    elif method == 'thread/backgroundTerminals/clean': reply(i,{})
    elif method == 'thread/backgroundTerminals/list':
        reply(i, {'data':[{'processId':'unknown'}] if mode()=='unclean' else [],'nextCursor':None})
    elif method == 'thread/read': reply(i, {'thread':{'id':thread_id,'status':{'type':status}}})
    else: send({'id':i,'error':{'code':-32601,'message':'unsupported fixture RPC'}})
if mode() == 'late-usage': usage(350)
if mode() == 'late-command': notify('item/started', {'threadId':thread_id,'turnId':turn,'item':{'type':'commandExecution','id':'late-command'}})
"#;

struct Project {
    root: TempDir,
    store: Store,
    task: Task,
    discovery: CodexDiscovery,
    policy: Policy,
    attempt: Attempt,
}
impl Project {
    fn new(mode: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("codex-fixture");
        fs::write(&executable, SERVER).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.path().join("mode"), mode).unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let discovery = CodexDiscovery::read(&executable, &workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store
            .create_task("test the product Codex adapter", &workspace)
            .unwrap();
        let model = ModelId {
            provider: "openai".into(),
            account: discovery.account.clone(),
            product: "codex".into(),
            model: "fixture-model".into(),
        };
        let policy = Policy {
            revision: "fixture".into(),
            models: vec![ModelPolicy {
                model: model.clone(),
                allow_workspace_write: true,
                limits: vec![
                    QuotaLimit {
                        window: "300m".into(),
                        max_percent: 80.,
                        max_age_ms: 60_000,
                    },
                    QuotaLimit {
                        window: "10080m".into(),
                        max_percent: 80.,
                        max_age_ms: 60_000,
                    },
                ],
            }],
        };
        let attempt = store
            .start_attempt(
                task.id,
                Assignment {
                    model,
                    role: "implementation".into(),
                    billing: Billing::Subscription,
                    writes_workspace: true,
                },
                &policy,
                &discovery.quota.observations,
                "protocol fixture",
            )
            .unwrap();
        Self {
            root,
            store,
            task,
            discovery,
            policy,
            attempt,
        }
    }
    fn connect(&mut self) -> CodexAttempt {
        CodexAttempt::connect(&mut self.store, self.attempt.id, &self.discovery, "low").unwrap()
    }
    fn mode(&self, mode: &str) {
        fs::write(self.root.path().join("mode"), mode).unwrap();
    }
}
fn completed(session: &mut CodexAttempt, store: &mut Store) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while session.state.turn_status == Some(TurnStatus::Running) {
        assert!(Instant::now() < deadline, "fixture turn did not complete");
        session
            .next_event(store, Duration::from_millis(100))
            .unwrap();
    }
}

#[test]
fn one_connection_handles_multiple_turns_without_double_counting() {
    let mut p = Project::new("early-events");
    let mut session = p.connect();
    let pid = session.running.as_ref().unwrap().record().leader.clone();
    for _ in 0..2 {
        session
            .start_turn(&mut p.store, "change the fixture")
            .unwrap();
        completed(&mut session, &mut p.store);
        while session.events.pop_front().is_some() {}
    }
    assert_eq!(session.running.as_ref().unwrap().record().leader, pid);
    assert!(session.close(&mut p.store).unwrap().confirmed());
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.tokens.input_tokens, Some(200));
    assert_eq!(report.tokens.output_tokens, Some(20));
    assert!(!report.tokens.incomplete);
    assert_eq!(report.task.state, TaskState::Waiting);
    assert_eq!(
        fs::read_to_string(p.task.workspace.join("result.txt")).unwrap(),
        "2"
    );
    let reopened = Store::open(&p.store.path).unwrap();
    let saved = CodexAttempt::saved(&reopened, p.attempt.id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.turns_started, 2);
    assert_eq!(saved.plan[0].0, "Change fixture file");
    assert!(reopened
        .events(p.task.id)
        .unwrap()
        .iter()
        .any(|e| e.kind == "provider_transition"));
    let params: Value =
        serde_json::from_slice(&fs::read(p.root.path().join("thread-params")).unwrap()).unwrap();
    assert_eq!(params["allowProviderModelFallback"], false);
    assert_eq!(params["environments"][0]["environmentId"], "local");
    assert_eq!(params["environments"].as_array().unwrap().len(), 1);
}

#[test]
fn owned_file_tool_updates_checkpoint_through_the_protocol() {
    let mut p = Project::new("file-tool");
    let mut session = p.connect();
    session
        .start_turn(&mut p.store, "write using Sitta")
        .unwrap();
    completed(&mut session, &mut p.store);
    assert_eq!(
        fs::read_to_string(p.task.workspace.join("owned.txt")).unwrap(),
        "product tool"
    );
    let reply: Value =
        serde_json::from_slice(&fs::read(p.root.path().join("file-result")).unwrap()).unwrap();
    assert_eq!(reply["success"], true);
    let checkpoint = p.store.handoff(p.task.id).unwrap().checkpoint.unwrap();
    assert!(checkpoint
        .progress
        .completed
        .iter()
        .any(|s| s.ends_with("owned.txt")));
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn file_tools_reject_stale_content_path_escapes_and_cancellation() {
    use std::os::unix::fs::symlink;
    let mut p = Project::new("");
    let workspace = &p.task.workspace;
    let content = json!({"path":"file.txt","content":"first","expected_sha256":null});
    p.store
        .provider_file_tool(p.attempt.id, Some("file.txt"), |w| {
            files::run(w, "sitta_write_file", &content)
        })
        .unwrap();
    let read = files::run(workspace, "sitta_read_file", &json!({"path":"file.txt"})).unwrap();
    assert_eq!(read["content"], "first");
    assert!(files::run(workspace, "sitta_write_file", &content).is_err());
    let replacement =
        json!({"path":"file.txt","content":"second","expected_sha256":read["sha256"]});
    p.store
        .provider_file_tool(p.attempt.id, Some("file.txt"), |w| {
            files::run(w, "sitta_write_file", &replacement)
        })
        .unwrap();
    fs::write(p.root.path().join("outside"), "keep").unwrap();
    symlink(p.root.path().join("outside"), workspace.join("link")).unwrap();
    symlink(p.root.path(), workspace.join("dir-link")).unwrap();
    for path in [
        "../outside",
        "/tmp/file",
        ".git/config",
        "link",
        "dir-link/outside",
    ] {
        assert!(files::run(
            workspace,
            "sitta_write_file",
            &json!({"path":path,"content":"bad","expected_sha256":null})
        )
        .is_err());
    }
    assert_eq!(
        fs::read_to_string(p.root.path().join("outside")).unwrap(),
        "keep"
    );
    fs::hard_link(workspace.join("file.txt"), workspace.join("hard-link")).unwrap();
    let read = files::run(workspace, "sitta_read_file", &json!({"path":"file.txt"})).unwrap();
    assert!(files::run(
        workspace,
        "sitta_write_file",
        &json!({"path":"file.txt","content":"bad","expected_sha256":read["sha256"]})
    )
    .is_err());
    p.store
        .request_stop(p.attempt.id, Outcome::Cancelled)
        .unwrap();
    assert!(p
        .store
        .provider_file_tool(p.attempt.id, Some("new.txt"), |w| files::run(
            w,
            "sitta_write_file",
            &json!({"path":"new.txt","content":"bad","expected_sha256":null})
        ))
        .is_err());
    assert!(!workspace.join("new.txt").exists());
}

#[test]
fn missing_last_turn_usage_is_not_promoted_to_a_complete_total() {
    let mut p = Project::new("");
    let mut session = p.connect();
    session.start_turn(&mut p.store, "first").unwrap();
    completed(&mut session, &mut p.store);
    session.events.clear();
    p.mode("no-usage");
    session.start_turn(&mut p.store, "second").unwrap();
    completed(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.tokens.input_tokens, Some(100));
    assert!(report.tokens.incomplete);
}

#[test]
fn cancellation_is_saved_before_rpc_and_partial_usage_survives() {
    let mut p = Project::new("hold");
    let mut session = p.connect();
    session
        .start_turn(&mut p.store, "wait for cancellation")
        .unwrap();
    session.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    completed(&mut session, &mut p.store);
    assert_eq!(
        fs::read_to_string(p.root.path().join("cancel-observed")).unwrap(),
        "Cancelled"
    );
    assert!(session.close(&mut p.store).unwrap().confirmed());
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.task.state, TaskState::Interrupted);
    assert_eq!(report.tokens.input_tokens, Some(100));
    assert!(report.tokens.incomplete);
}

#[test]
fn quota_is_refreshed_before_each_turn_and_events_interrupt_active_work() {
    let mut p = Project::new("");
    let mut session = p.connect();
    p.mode("quota-high");
    assert!(session.start_turn(&mut p.store, "must not run").is_err());
    assert!(!p.root.path().join("turn-requests").exists());
    p.mode("quota-event");
    session
        .start_turn(&mut p.store, "run until quota update")
        .unwrap();
    completed(&mut session, &mut p.store);
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().stop_requested,
        Some(Outcome::Fallback)
    );
    assert_eq!(
        fs::read_to_string(p.root.path().join("cancel-observed")).unwrap(),
        "Fallback"
    );
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn cancellation_during_quota_refresh_prevents_turn_submission() {
    let mut p = Project::new("");
    let mut session = p.connect();
    p.mode("cancel-before-submit");
    let root = p.root.path().to_owned();
    let id = p.attempt.id;
    let worker = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !root.join("quota-ready").exists() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        Store::open(&root.join("tasks.sqlite"))
            .unwrap()
            .request_stop(id, Outcome::Cancelled)
            .unwrap();
        fs::write(root.join("quota-release"), "").unwrap();
    });
    assert!(session.start_turn(&mut p.store, "must not run").is_err());
    worker.join().unwrap();
    assert!(!p.root.path().join("turn-requests").exists());
    p.mode("");
    assert!(session.close(&mut p.store).unwrap().confirmed());
    assert_eq!(
        p.store.task(p.task.id).unwrap().state,
        TaskState::Interrupted
    );
}

#[test]
fn unexpected_execution_or_remaining_background_work_keeps_the_lease() {
    for mode in ["command", "native-file", "unclean", "late-command"] {
        let mut p = Project::new(mode);
        let mut session = p.connect();
        session
            .start_turn(&mut p.store, "test cleanup evidence")
            .unwrap();
        completed(&mut session, &mut p.store);
        match session.close(&mut p.store) {
            Ok(proof) => assert!(!proof.confirmed()),
            Err(_) => {
                assert!(!session
                    .abort(&mut p.store, Outcome::Failed)
                    .unwrap()
                    .confirmed());
            }
        }
        assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
        assert!(p
            .store
            .start_attempt(
                p.task.id,
                p.attempt.assignment.clone(),
                &p.policy,
                &p.discovery.quota.observations,
                "must remain blocked"
            )
            .is_err());
    }
}

#[test]
fn malformed_and_oversized_output_fail_closed_without_hanging() {
    for mode in ["malformed", "oversized"] {
        let mut p = Project::new(mode);
        let mut session = p.connect();
        let started = session.start_turn(&mut p.store, "invalid protocol output");
        let error = if started.is_err() {
            true
        } else {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                assert!(Instant::now() < deadline);
                if session
                    .next_event(&mut p.store, Duration::from_millis(100))
                    .is_err()
                {
                    break true;
                }
            }
        };
        assert!(error && session.state.protocol_failed);
        assert!(!session
            .abort(&mut p.store, Outcome::Failed)
            .unwrap()
            .confirmed());
        assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    }
}

#[test]
fn stderr_is_drained_and_usage_before_eof_is_included() {
    for mode in ["stderr", "late-usage", "request"] {
        let mut p = Project::new(mode);
        let mut session = p.connect();
        session
            .start_turn(&mut p.store, "test pipe behavior")
            .unwrap();
        completed(&mut session, &mut p.store);
        assert!(session.close(&mut p.store).unwrap().confirmed());
        assert_eq!(
            p.store.report(p.task.id).unwrap().tokens.input_tokens,
            Some(if mode == "late-usage" { 350 } else { 100 })
        );
    }
}

#[test]
fn quota_identity_missing_values_and_new_uncapped_windows_are_rejected() {
    let p = Project::new("");
    for mode in ["apikey", "wrong-account", "missing-reset"] {
        p.mode(mode);
        assert!(CodexDiscovery::read(&p.discovery.executable, &p.task.workspace).is_err());
    }
    let mut policy = p.policy.clone();
    policy.models[0].limits.pop();
    assert!(p
        .discovery
        .quota
        .authorize(&p.attempt.assignment, &policy, now().unwrap())
        .is_err());
    let raw = json!({"accountId":"account-fixture", "ordinaryUsageAllowed":true,
        "rateLimitsByLimitId":{"codex":{"limitId":"codex", "primary":{"usedPercent":0,
            "windowDurationMins":10080, "resetsAt":now().unwrap()/1000+1000}, "secondary":null}}});
    let quota = protocol::quota("account-fixture", &raw, now().unwrap()).unwrap();
    assert_eq!(quota.observations.len(), 1);
    assert_eq!(quota.observations[0].bucket.window, "10080m");
    assert!(quota
        .authorize(&p.attempt.assignment, &p.policy, now().unwrap())
        .is_err());
    let mut quota = p.discovery.quota.clone();
    let mut additional = quota.observations[0].clone();
    additional.bucket.product = "unmapped-product".into();
    quota.observations.push(additional);
    assert!(quota
        .authorize(&p.attempt.assignment, &p.policy, now().unwrap())
        .is_err());
}

#[test]
fn v2_migration_preserves_active_attempt_and_rejects_unsupported_cli() {
    let p = Project::new("old-version");
    p.store
        .db
        .execute_batch(
            "DROP TABLE provider_snapshots; DROP TABLE provider_states; PRAGMA user_version=2;",
        )
        .unwrap();
    let mut reopened = Store::open(&p.store.path).unwrap();
    assert_eq!(reopened.attempt(p.attempt.id).unwrap().id, p.attempt.id);
    assert!(CodexAttempt::connect(&mut reopened, p.attempt.id, &p.discovery, "low").is_err());
    assert!(!p.root.path().join("turn-requests").exists());
}

/// Explicit opt-in only: this consumes the user's managed ChatGPT subscription.
/// Test deadlines bound this fixture; the product has no overall turn deadline.
#[test]
#[ignore = "requires SITTA_CODEX_BIN and SITTA_CODEX_MODEL; uses a real ChatGPT subscription"]
fn live_subscription_edit_reuse_and_cancel() {
    let executable =
        PathBuf::from(std::env::var_os("SITTA_CODEX_BIN").expect("set SITTA_CODEX_BIN explicitly"));
    let model_name = std::env::var("SITTA_CODEX_MODEL").expect("set SITTA_CODEX_MODEL explicitly");
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let admit = |store: &mut Store, discovery: &CodexDiscovery, request: &str| {
        let task = store.create_task(request, &workspace).unwrap();
        let model = ModelId {
            provider: "openai".into(),
            account: discovery.account.clone(),
            product: "codex".into(),
            model: model_name.clone(),
        };
        let limits = discovery
            .quota
            .observations
            .iter()
            .filter(|o| o.bucket.product == "codex")
            .map(|o| QuotaLimit {
                window: o.bucket.window.clone(),
                max_percent: 80.,
                max_age_ms: 60_000,
            })
            .collect();
        let policy = Policy {
            revision: "explicit-live-test".into(),
            models: vec![ModelPolicy {
                model: model.clone(),
                allow_workspace_write: true,
                limits,
            }],
        };
        let assignment = Assignment {
            model,
            role: "implementation".into(),
            billing: Billing::Subscription,
            writes_workspace: true,
        };
        let attempt = store
            .start_attempt(
                task.id,
                assignment,
                &policy,
                &discovery.quota.observations,
                "explicit live integration test",
            )
            .unwrap();
        (task, attempt)
    };
    let wait_turn = |session: &mut CodexAttempt, store: &mut Store| {
        let deadline = Instant::now() + Duration::from_secs(120);
        while session.state.turn_status == Some(TurnStatus::Running) {
            assert!(Instant::now() < deadline, "live test deadline reached");
            if let Some(CodexEvent::Message {
                text,
                complete: true,
                ..
            }) = session.next_event(store, Duration::from_secs(1)).unwrap()
            {
                eprintln!("live model response: {text}");
            }
        }
        session.events.clear();
    };
    eprintln!("live: discover subscription and connect");
    let discovery = CodexDiscovery::read(&executable, &workspace).unwrap();
    let (task, attempt) = admit(
        &mut store,
        &discovery,
        "Create and extend two pure arithmetic functions",
    );
    let mut session = CodexAttempt::connect(&mut store, attempt.id, &discovery, "low").unwrap();
    let pid = session.running.as_ref().unwrap().record().leader.clone();
    for prompt in [
        "Use sitta_write_file to create arithmetic.py containing exactly a Python function add(a, b) that returns a + b. Do not run commands, delegate, add tests or create other files. Finish briefly.",
        "Use sitta_read_file and sitta_write_file to add subtract(a, b), returning a - b, to arithmetic.py, keeping add(a, b) unchanged. Do not run commands, delegate or create other files. Finish briefly.",
    ] {
        eprintln!("live: start file-edit turn");
        session.start_turn(&mut store, prompt).unwrap();
        wait_turn(&mut session, &mut store);
        assert_eq!(session.state.turn_status, Some(TurnStatus::Completed));
    }
    assert_eq!(session.running.as_ref().unwrap().record().leader, pid);
    eprintln!("live: verify provider and process cleanup");
    assert!(session.close(&mut store).unwrap().confirmed());
    let check = r#"import ast; from pathlib import Path; expected = 'def add(a, b):\n    return a + b\n\ndef subtract(a, b):\n    return a - b\n'; assert ast.dump(ast.parse(Path('arithmetic.py').read_text())) == ast.dump(ast.parse(expected))"#;
    // Parse, never execute, the generated file. The checker is independent of
    // the implementing model and rejects additional functions or side effects.
    let checked = Command::new("/usr/bin/python3")
        .args(["-I", "-c", check])
        .current_dir(&workspace)
        .status()
        .unwrap();
    assert!(checked.success());
    let checkpoint = store.handoff(task.id).unwrap().checkpoint.unwrap();
    let verification = store
        .record_verification(
            task.id,
            Verification {
                checkpoint_id: checkpoint.id,
                workspace_revision: checkpoint.workspace_revision,
                verifier: "independent AST comparison".into(),
                checks: vec![CheckResult {
                    command: vec![
                        "/usr/bin/python3".into(),
                        "-I".into(),
                        "-c".into(),
                        check.into(),
                    ],
                    exit_code: checked.code().unwrap(),
                }],
            },
        )
        .unwrap();
    store.complete_task(task.id, verification).unwrap();
    let report = store.report(task.id).unwrap();
    eprintln!(
        "live completed: {}",
        serde_json::to_string(&json!({"model":model_name,
        "turns":2,"same_process":true,"state":report.task.state,"tokens":report.tokens,
        "meters":report.attempts[0].usage}))
        .unwrap()
    );

    eprintln!("live: new attempt and explicit cancellation");
    let discovery = CodexDiscovery::read(&executable, &workspace).unwrap();
    let (task, attempt) = admit(
        &mut store,
        &discovery,
        "Verify cancellation of a provider turn",
    );
    let mut session = CodexAttempt::connect(&mut store, attempt.id, &discovery, "low").unwrap();
    session
        .start_turn(
            &mut store,
            "Explain the two arithmetic functions briefly. Do not modify files or use tools.",
        )
        .unwrap();
    session.interrupt(&mut store, Outcome::Cancelled).unwrap();
    wait_turn(&mut session, &mut store);
    assert!(session.close(&mut store).unwrap().confirmed());
    let report = store.report(task.id).unwrap();
    assert_eq!(report.task.state, TaskState::Interrupted);
    eprintln!(
        "live cancelled: {}",
        serde_json::to_string(&json!({"model":model_name,
        "state":report.task.state,"tokens":report.tokens,"meters":report.attempts[0].usage}))
        .unwrap()
    );
}

#[test]
fn unsafe_events_from_other_turns_or_threads_keep_the_lease() {
    for mode in ["stale-start", "stale-completed", "foreign-start"] {
        let mut p = Project::new(mode);
        let mut session = p.connect();
        for _ in 0..2 {
            session.start_turn(&mut p.store, "fixture").unwrap();
            completed(&mut session, &mut p.store);
            session.events.clear();
        }
        assert!(!session.close(&mut p.store).unwrap().confirmed(), "{mode}");
        assert!(session.state.external_writers_possible);
        assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
        assert!(
            CodexAttempt::saved(&p.store, p.attempt.id)
                .unwrap()
                .unwrap()
                .external_writers_possible
        );
    }
}

#[test]
fn empty_unmapped_quota_buckets_block_snapshots_and_events() {
    let mut p = Project::new("");
    let unknown = json!({"limitId":"unmapped-product","primary":null,"secondary":null,
        "rateLimitReachedType":null,"spendControlReached":null});
    let mut updated = p.discovery.quota.clone();
    updated
        .update_bucket(&p.discovery.account, &unknown, now().unwrap())
        .unwrap();
    assert!(updated
        .authorize(&p.attempt.assignment, &p.policy, now().unwrap())
        .is_err());
    let raw = json!({"accountId":p.discovery.account,"ordinaryUsageAllowed":true,
        "rateLimitsByLimitId":{"codex":{"limitId":"codex",
        "primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":now().unwrap()/1000+3600},
        "secondary":{"usedPercent":20,"windowDurationMins":10080,"resetsAt":now().unwrap()/1000+604800}},
        "unmapped-product":unknown}});
    let snapshot = protocol::quota(&p.discovery.account, &raw, now().unwrap()).unwrap();
    assert!(snapshot
        .authorize(&p.attempt.assignment, &p.policy, now().unwrap())
        .is_err());
    let mut session = p.connect();
    p.mode("empty-quota-event");
    session.start_turn(&mut p.store, "wait for quota").unwrap();
    completed(&mut session, &mut p.store);
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().stop_requested,
        Some(Outcome::Fallback)
    );
    assert!(session
        .state
        .quota
        .blocked_products
        .contains(&"unmapped-product".into()));
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn rejected_quota_refresh_is_saved_before_returning() {
    let mut p = Project::new("");
    let mut session = p.connect();
    p.mode("quota-high");
    assert!(session.start_turn(&mut p.store, "must not run").is_err());
    assert!(!p.root.path().join("turn-requests").exists());
    let reopened = Store::open(&p.store.path).unwrap();
    let saved = CodexAttempt::saved(&reopened, p.attempt.id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.quota.observations[0].used_percent, 90.);
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn file_creation_honors_umask_and_replacement_preserves_mode() {
    for (mask, expected) in [(0o077, 0o600), (0o027, 0o640), (0o022, 0o644)] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--ignored",
                "--exact",
                "codex::tests::file_permission_child",
            ])
            .env("SITTA_TEST_FILE_MODE", expected.to_string());
        // umask is process-global: only change it in an isolated test child.
        unsafe {
            child.pre_exec(move || {
                libc::umask(mask);
                Ok(())
            });
        }
        let result = child.output().unwrap();
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
#[ignore = "subprocess fixture for file permission tests"]
fn file_permission_child() {
    let expected: u32 = std::env::var("SITTA_TEST_FILE_MODE")
        .unwrap()
        .parse()
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let created = files::run(
        root.path(),
        "sitta_write_file",
        &json!({"path":"private.txt", "content":"first", "expected_sha256":null}),
    )
    .unwrap();
    let path = root.path().join("private.txt");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        expected
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
    files::run(
        root.path(),
        "sitta_write_file",
        &json!({"path":"private.txt", "content":"second", "expected_sha256":created["sha256"]}),
    )
    .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o750
    );
}

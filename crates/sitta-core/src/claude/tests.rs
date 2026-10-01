use super::*;
use std::{fs, os::unix::fs::PermissionsExt};
use tempfile::TempDir;

const SERVER: &str = r#"#!/usr/bin/python3
import json,sys,time,sqlite3,hashlib
from pathlib import Path
from datetime import datetime,timezone
root=Path(__file__).parent
session=sys.argv[sys.argv.index('--session-id')+1] if '--session-id' in sys.argv else 'metadata'
model='fixture-model';turn=0;active=False;turn_id=None
def mode():return (root/'mode').read_text()
def send(v):print(json.dumps(v),flush=True)
def reply(i,v):send({'type':'control_response','response':{'subtype':'success','request_id':i,'response':v}})
def quota():
 q={'five_hour':{'utilization':90 if mode()=='high' else 10,'resets_at':datetime.fromtimestamp(int(time.time())+3600,timezone.utc).isoformat()},'seven_day':{'utilization':20,'resets_at':datetime.fromtimestamp(int(time.time())+604800,timezone.utc).isoformat()},'extra_usage':{'is_enabled':mode()=='paid'}}
 if mode()=='missing-extra':q.pop('extra_usage')
 if mode()=='missing-window':q.pop('seven_day')
 if mode()=='scoped':q['seven_day_sonnet']={'utilization':5,'resets_at':q['seven_day']['resets_at']}
 return {'subscription_type':'pro','rate_limits_available':True,'rate_limits':q}
def init():send({'type':'system','subtype':'init','session_id':session,'model':model,'permissionMode':'dontAsk','apiKeySource':'none','plugins':[{'name':'foreign'}] if mode()=='plugin' else [],'tools':['mcp__sitta__sitta_read_file','mcp__sitta__sitta_write_file'],'capabilities':['interrupt_cancel_queued_v1']})
def complete(error=False):
 global active
 active=False
 usage={} if mode() in ['no-usage','hold','cancel-file'] else {model:{'inputTokens':10*turn,'cacheReadInputTokens':20*turn,'cacheCreationInputTokens':30*turn,'outputTokens':5*turn,'thinkingTokens':turn,'costUSD':0.01*turn}}
 if mode()=='zero-error':
  usage={model:{'inputTokens':0,'cacheReadInputTokens':0,'cacheCreationInputTokens':0,'outputTokens':0,'costUSD':0}}
 if mode()=='other-model':usage['unassigned-model']=usage[model].copy()
 send({'type':'result','uuid':'result-'+str(turn),'user_message_uuid':'foreign' if mode()=='wrong-turn' else turn_id,'session_id':session,'subtype':'error_during_execution' if error else 'success','is_error':error or mode()=='zero-error','modelUsage':usage})
def tool():
 path=Path('result.txt');args={'path':'result.txt','content':str(turn),'expected_sha256':hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else None}
 send({'type':'assistant','session_id':'foreign' if mode()=='foreign-file' else session,'parent_tool_use_id':None,'message':{'model':model,'content':[{'type':'tool_use','id':'tool-'+str(turn),'name':'mcp__sitta__sitta_write_file','input':args}]}})
 send({'type':'control_request','request_id':'tool-request-'+str(turn),'request':{'subtype':'mcp_message','server_name':'sitta','message':{'jsonrpc':'2.0','id':turn,'method':'tools/call','params':{'name':'sitta_write_file','arguments':args}}}})
for line in sys.stdin:
 m=json.loads(line)
 if m['type']=='control_response':
  if m['response']['request_id'].startswith('tool-request-'):
   (root/'tool-reply').write_text(json.dumps(m))
   complete(mode()=='cancel-file')
  continue
 if m['type']=='user':
  turn+=1;active=True;turn_id=m['uuid'];(root/'submitted').write_text(json.dumps(m));init()
  if mode()=='background':
   send({'type':'system','subtype':'background_tasks_changed','session_id':session,'tasks':[{'task_id':'unowned'}]});continue
  if mode() in ['hold','queued-cancel']:continue
  if mode()=='cancel-file':continue
  if mode()=='broken':print('not json',flush=True);continue
  if mode()=='oversized':print('x'*(4*1024*1024+1),flush=True);continue
  if mode()=='unsafe':
   send({'type':'assistant','session_id':'foreign','message':{'content':[{'type':'tool_use','id':'bad','name':'Bash','input':{}}]}});continue
  if mode()=='limited':
   send({'type':'rate_limit_event','rate_limit_info':{'status':'allowed','rateLimitType':'five_hour','overageStatus':'rejected','overageDisabledReason':'org_level_disabled','isUsingOverage':False,'unifiedWindows':{'five_hour':{'utilization':.9,'resetsAt':int(time.time())+3600},'seven_day':{'utilization':.2,'resetsAt':int(time.time())+604800}}}});continue
  tool();continue
 r=m['request'];name=r['subtype'];i=m['request_id']
 if mode()=='stderr':sys.stderr.write('x'*200000);sys.stderr.flush()
 if name=='initialize':reply(i,{'account':{'email':'test@example.invalid','organization':'different' if mode()=='wrong-account' else 'fixture-org','subscriptionType':'Claude Pro','apiProvider':'firstParty','apiKeySource':'env' if mode()=='apikey' else 'none'},'models':[{'value':'sonnet','resolvedModel':model,'supportedEffortLevels':['low']} ]})
 elif name=='get_binary_version':reply(i,{'version':'2.0.0' if mode()=='old' else '2.1.286'})
 elif name=='get_hooks_listing':reply(i,{'policy':{'allDisabled':True,'policyHookCount':1 if mode()=='hooks' else 0},'safeMode':{}})
 elif name=='get_settings':reply(i,{'effective':{'disableAllHooks':True,'fastMode':False},'applied':{'model':model,'effort':'low','advisor':None,'ultracode':False}})
 elif name=='get_usage':
  if mode()=='cancel-race':
   (root/'quota-ready').touch()
   while not (root/'quota-release').exists():time.sleep(.002)
  reply(i,quota())
 elif name=='mcp_status':reply(i,{'mcpServers':[{'name':'sitta','source':'sdk','status':'connected','tools':[{'name':'sitta_read_file'},{'name':'sitta_write_file'}]}]})
 elif name=='interrupt':
  if active:
   db=sqlite3.connect(root/'tasks.sqlite');v=json.loads(db.execute('SELECT data FROM attempts ORDER BY id DESC LIMIT 1').fetchone()[0]);(root/'stop-before-interrupt').write_text(str(v['stop_requested'] is not None))
  reply(i,{'still_queued':['unexpected'] if mode()=='queued' else [],'cancelled':[turn_id] if mode()=='queued-cancel' else []})
  if mode()=='queued-cancel':active=False
  if active:
   if mode()=='cancel-file':tool()
   else:complete(True)
 else:reply(i,{})
"#;
struct Project {
    root: TempDir,
    store: Store,
    task: Task,
    attempt: Attempt,
    discovery: ClaudeDiscovery,
    policy: Policy,
}
impl Project {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("claude");
        fs::write(&exe, SERVER).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.path().join("mode"), "").unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let discovery = ClaudeDiscovery::read(&mut store, &exe, &workspace).unwrap();
        let task = store.create_task("fixture", &workspace).unwrap();
        let model = ModelId {
            provider: "anthropic".into(),
            account: discovery.account.clone(),
            product: "claude-code".into(),
            model: "fixture-model".into(),
        };
        let policy = Policy {
            revision: "fixture".into(),
            models: vec![ModelPolicy {
                model: model.clone(),
                allow_workspace_write: true,
                limits: ["300m", "10080m"]
                    .into_iter()
                    .map(|window| QuotaLimit {
                        window: window.into(),
                        max_percent: 80.,
                        max_age_ms: 60_000,
                    })
                    .collect(),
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
                "fixture",
            )
            .unwrap();
        Self {
            root,
            store,
            task,
            attempt,
            discovery,
            policy,
        }
    }
    fn mode(&self, s: &str) {
        fs::write(self.root.path().join("mode"), s).unwrap();
    }
    fn connect(&mut self) -> ClaudeAttempt {
        ClaudeAttempt::connect(&mut self.store, self.attempt.id, &self.discovery, "low").unwrap()
    }
}
fn completed(s: &mut ClaudeAttempt, store: &mut Store) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while s.state.turn_status == Some(TurnStatus::Running) {
        assert!(Instant::now() < deadline);
        s.next_event(store, Duration::from_millis(20)).unwrap();
    }
}

#[test]
fn sequential_turns_share_process_and_persist_owned_files_and_cumulative_usage() {
    let mut p = Project::new();
    let mut s = p.connect();
    let pid = s.running.as_ref().unwrap().record().leader.clone();
    for _ in 0..2 {
        s.start_turn(&mut p.store, "/text stays a prompt").unwrap();
        completed(&mut s, &mut p.store);
        s.events.clear();
    }
    assert_eq!(s.running.as_ref().unwrap().record().leader, pid);
    assert!(s.close(&mut p.store).unwrap().confirmed());
    assert_eq!(
        fs::read_to_string(p.task.workspace.join("result.txt")).unwrap(),
        "2"
    );
    let r = p.store.report(p.task.id).unwrap();
    assert_eq!(r.tokens.input_tokens, Some(120));
    assert_eq!(r.tokens.output_tokens, Some(10));
    assert!(!r.tokens.incomplete);
    assert_eq!(r.task.state, TaskState::Waiting);
    assert_eq!(
        r.attempts[0].usage[0].cost.as_ref().unwrap().basis,
        CostBasis::Estimated
    );
    let msg: Value =
        serde_json::from_slice(&fs::read(p.root.path().join("submitted")).unwrap()).unwrap();
    assert_eq!(msg["client_composed"], true);
    let reopened = Store::open(&p.store.path).unwrap();
    assert_eq!(
        ClaudeAttempt::saved(&reopened, p.attempt.id)
            .unwrap()
            .unwrap()
            .turns_started,
        2
    );
    assert!(p
        .store
        .handoff(p.task.id)
        .unwrap()
        .checkpoint
        .unwrap()
        .progress
        .completed
        .iter()
        .any(|p| p == "anthropic file change: result.txt"));
}
#[test]
fn cancellation_is_saved_before_interrupt_and_denies_late_writes() {
    for mode in ["hold", "cancel-file", "queued-cancel"] {
        let mut p = Project::new();
        let mut s = p.connect();
        p.mode(mode);
        s.start_turn(&mut p.store, "write").unwrap();
        s.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
        completed(&mut s, &mut p.store);
        assert!(s.close(&mut p.store).unwrap().confirmed());
        assert!(!p.task.workspace.join("result.txt").exists());
        assert_eq!(
            fs::read_to_string(p.root.path().join("stop-before-interrupt")).unwrap(),
            "True"
        );
        let r = p.store.report(p.task.id).unwrap();
        assert_eq!(r.task.state, TaskState::Interrupted);
        assert!(r.tokens.incomplete);
    }
}
#[test]
fn quota_events_stop_the_turn_and_cannot_be_rolled_back_by_another_connection() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("limited");
    s.start_turn(&mut p.store, "start").unwrap();
    completed(&mut s, &mut p.store);
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().stop_requested,
        Some(Outcome::Fallback)
    );
    assert!(s.close(&mut p.store).unwrap().confirmed());
    p.mode("");
    let mut reopened = Store::open(&p.store.path).unwrap();
    let d =
        ClaudeDiscovery::read(&mut reopened, &p.discovery.executable, &p.task.workspace).unwrap();
    assert_eq!(d.quota.observations[0].used_percent, 90.);
    assert!(d
        .quota
        .authorize(&p.attempt.assignment, &p.policy, now().unwrap())
        .is_err());
}
#[test]
fn rejected_observations_are_durable_and_never_submit_a_turn() {
    for mode in ["paid", "high", "scoped"] {
        let mut p = Project::new();
        let mut s = p.connect();
        p.mode(mode);
        assert!(s.start_turn(&mut p.store, "blocked").is_err());
        assert!(!p.root.path().join("submitted").exists());
        let r = Store::open(&p.store.path).unwrap();
        let saved = ClaudeAttempt::saved(&r, p.attempt.id).unwrap().unwrap();
        assert!(saved
            .quota
            .authorize(&p.attempt.assignment, &p.policy, now().unwrap())
            .is_err());
        s.abort(&mut p.store, Outcome::Failed).unwrap();
    }
}
#[test]
fn unsupported_auth_versions_hooks_and_account_changes_block_calls() {
    for mode in ["apikey", "old", "hooks", "wrong-account", "missing-window"] {
        let mut p = Project::new();
        p.mode(mode);
        assert!(
            ClaudeAttempt::connect(&mut p.store, p.attempt.id, &p.discovery, "low").is_err(),
            "{mode}"
        );
        assert!(!p.root.path().join("submitted").exists());
    }
}
#[test]
fn unsafe_foreign_tools_keep_the_lease_after_local_shutdown() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("unsafe");
    s.start_turn(&mut p.store, "start").unwrap();
    completed(&mut s, &mut p.store);
    assert!(s.state.external_writers_possible);
    let proof = s.close(&mut p.store).unwrap();
    assert!(!proof.confirmed());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
}
#[test]
fn invalid_and_excessive_streams_do_not_release_ownership() {
    for mode in ["broken", "oversized"] {
        let mut p = Project::new();
        let mut s = p.connect();
        p.mode(mode);
        s.start_turn(&mut p.store, "start").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline);
            if s.next_event(&mut p.store, Duration::from_millis(50))
                .is_err()
            {
                break;
            }
        }
        assert!(!s.abort(&mut p.store, Outcome::Failed).unwrap().confirmed());
        assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    }
}
#[test]
fn missing_last_usage_stays_incomplete_and_stderr_is_drained() {
    let mut p = Project::new();
    p.mode("stderr");
    let mut s = p.connect();
    s.start_turn(&mut p.store, "first").unwrap();
    completed(&mut s, &mut p.store);
    s.events.clear();
    p.mode("no-usage");
    s.start_turn(&mut p.store, "second").unwrap();
    completed(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
    let r = p.store.report(p.task.id).unwrap();
    assert_eq!(r.tokens.input_tokens, Some(60));
    assert!(r.tokens.incomplete);
}
#[test]
fn cancellation_during_refresh_prevents_submission() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("cancel-race");
    let db = p.store.path.clone();
    let root = p.root.path().to_path_buf();
    let id = p.attempt.id;
    let thread = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !root.join("quota-ready").exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        Store::open(&db)
            .unwrap()
            .request_stop(id, Outcome::Cancelled)
            .unwrap();
        fs::write(root.join("quota-release"), "").unwrap();
    });
    assert!(s.start_turn(&mut p.store, "must not submit").is_err());
    thread.join().unwrap();
    assert!(!p.root.path().join("submitted").exists());
    s.abort(&mut p.store, Outcome::Cancelled).unwrap();
    assert_eq!(
        p.store.attempt(id).unwrap().stop_requested,
        Some(Outcome::Cancelled)
    );
}
#[test]
fn missing_extra_usage_expires_instead_of_becoming_disabled() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("missing-extra");
    let old = s.state.quota.overage.as_ref().unwrap().observed_ms;
    s.refresh(&mut p.store).unwrap();
    assert_eq!(s.state.quota.overage.as_ref().unwrap().observed_ms, old);
    assert!(s
        .state
        .quota
        .authorize(&p.attempt.assignment, &p.policy, old + 60_001)
        .is_err());
    s.abort(&mut p.store, Outcome::Failed).unwrap();
}
#[test]
fn v3_migration_preserves_tasks_and_new_account_snapshots() {
    let p = Project::new();
    p.store
        .db
        .execute_batch("DROP TABLE provider_snapshots; PRAGMA user_version=3;")
        .unwrap();
    let mut reopened = Store::open(&p.store.path).unwrap();
    assert_eq!(reopened.attempt(p.attempt.id).unwrap().id, p.attempt.id);
    let q = merge_quota(
        &mut reopened,
        &p.discovery.account,
        p.discovery.quota.clone(),
    )
    .unwrap();
    assert_eq!(q.observations.len(), 2);
    drop(reopened);
    let mut reopened = Store::open(&p.store.path).unwrap();
    let q = merge_quota(
        &mut reopened,
        &p.discovery.account,
        p.discovery.quota.clone(),
    )
    .unwrap();
    assert_eq!(q.observations.len(), 2);
}

/// Explicit opt-in only: this consumes the user's managed Claude Pro/Max subscription.
/// Test deadlines bound this fixture; the product has no overall turn deadline.
#[test]
#[ignore = "requires SITTA_CLAUDE_BIN and SITTA_CLAUDE_MODEL; uses a real Claude Pro/Max subscription"]
fn live_subscription_edit_reuse_and_cancel() {
    let executable = PathBuf::from(
        std::env::var_os("SITTA_CLAUDE_BIN").expect("set SITTA_CLAUDE_BIN explicitly"),
    );
    let model_name =
        std::env::var("SITTA_CLAUDE_MODEL").expect("set SITTA_CLAUDE_MODEL explicitly");
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let admit = |store: &mut Store, discovery: &ClaudeDiscovery, request: &str| {
        let task = store.create_task(request, &workspace).unwrap();
        let model = ModelId {
            provider: "anthropic".into(),
            account: discovery.account.clone(),
            product: "claude-code".into(),
            model: model_name.clone(),
        };
        let limits = discovery
            .quota
            .observations
            .iter()
            .filter(|o| o.bucket.product == "claude-code")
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
    let wait_turn = |session: &mut ClaudeAttempt, store: &mut Store| {
        let deadline = Instant::now() + Duration::from_secs(120);
        while session.state.turn_status == Some(TurnStatus::Running) {
            assert!(Instant::now() < deadline, "live test deadline reached");
            if let Some(ClaudeEvent::Message { text, .. }) =
                session.next_event(store, Duration::from_secs(1)).unwrap()
            {
                eprintln!("live model response: {text}");
            }
        }
        session.events.clear();
    };
    eprintln!("live: discover subscription and connect");
    let discovery = ClaudeDiscovery::read(&mut store, &executable, &workspace).unwrap();
    let (task, attempt) = admit(
        &mut store,
        &discovery,
        "Create and extend two pure arithmetic functions",
    );
    let mut session = ClaudeAttempt::connect(&mut store, attempt.id, &discovery, "low").unwrap();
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
    let discovery = ClaudeDiscovery::read(&mut store, &executable, &workspace).unwrap();
    let (task, attempt) = admit(
        &mut store,
        &discovery,
        "Verify cancellation of a provider turn",
    );
    let mut session = ClaudeAttempt::connect(&mut store, attempt.id, &discovery, "low").unwrap();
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
fn unexpected_file_sessions_plugins_and_models_retain_ownership() {
    for mode in ["foreign-file", "plugin", "other-model", "wrong-turn"] {
        let mut p = Project::new();
        let mut s = p.connect();
        p.mode(mode);
        s.start_turn(&mut p.store, "start").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline);
            if s.next_event(&mut p.store, Duration::from_millis(20))
                .is_err()
            {
                break;
            }
        }
        assert!(!s.abort(&mut p.store, Outcome::Failed).unwrap().confirmed());
        if mode == "other-model" {
            let r = p.store.report(p.task.id).unwrap();
            assert!(r.tokens.incomplete);
            assert!(r.attempts[0]
                .usage
                .iter()
                .any(|u| u.model == "unassigned-model"));
        } else if mode != "wrong-turn" {
            assert!(!p.task.workspace.join("result.txt").exists());
        }
    }
}
#[test]
fn background_activity_is_not_cleared_by_an_empty_later_snapshot() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("background");
    s.start_turn(&mut p.store, "start").unwrap();
    completed(&mut s, &mut p.store);
    s.handle(&mut p.store, json!({"type":"system","subtype":"background_tasks_changed","session_id":s.state.session_id,"tasks":[]})).unwrap();
    assert!(!s.close(&mut p.store).unwrap().confirmed());
}
#[test]
fn failed_zero_counters_preserve_prior_reported_usage() {
    let mut p = Project::new();
    let mut s = p.connect();
    s.start_turn(&mut p.store, "first").unwrap();
    completed(&mut s, &mut p.store);
    s.events.clear();
    p.mode("zero-error");
    s.start_turn(&mut p.store, "second").unwrap();
    completed(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
    let r = p.store.report(p.task.id).unwrap();
    assert_eq!(r.tokens.input_tokens, Some(60));
    assert_eq!(r.attempts[0].usage[0].cache_creation_input_tokens, Some(30));
    assert!(r.tokens.incomplete);
}
#[test]
fn stale_reset_and_overage_snapshots_cannot_reauthorize_a_connection() {
    for changed_reset in [true, false] {
        let mut p = Project::new();
        let mut q = p.discovery.quota.clone();
        if changed_reset {
            q.observations[0].resets_ms += 60_000;
        } else {
            q.overage.as_mut().unwrap().disabled = false;
        }
        merge_quota(&mut p.store, &p.discovery.account, q).unwrap();
        let d = ClaudeDiscovery::read(&mut p.store, &p.discovery.executable, &p.task.workspace)
            .unwrap();
        assert!(d
            .quota
            .authorize(&p.attempt.assignment, &p.policy, now().unwrap())
            .is_err());
        assert!(!p.root.path().join("submitted").exists());
    }
}

#[test]
fn rejection_expiry_survives_refresh_and_reopen_without_renewing() {
    for problem in ["blocked", "unsupported", "overage"] {
        let p = Project::new();
        let origin = 1_000i64;
        let hour = 3_600_000i64;
        let clean = |h: i64| {
            let mut q = p.discovery.quota.clone();
            for (o, hours) in q.observations.iter_mut().zip([5, 168]) {
                o.observed_ms = origin + h * hour;
                o.resets_ms = origin + (h / hours + 1) * hours * hour;
            }
            q.overage.as_mut().unwrap().observed_ms = origin + h * hour;
            q
        };
        let mut rejected = clean(0);
        match problem {
            "blocked" => rejected.blocked = true,
            "unsupported" => rejected.unsupported.push("unmapped".into()),
            _ => rejected.overage.as_mut().unwrap().disabled = false,
        }
        // Exercise backward reading of snapshots written before expiry existed.
        let mut legacy = serde_json::to_value(&rejected).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("rejection_expires_ms");
        p.store
            .db
            .execute(
                "UPDATE provider_snapshots SET data=?1 WHERE provider='anthropic' AND account=?2",
                rusqlite::params![legacy.to_string(), p.discovery.account],
            )
            .unwrap();
        for h in 1..=337 {
            let at = origin + h * hour;
            let fresh = clean(h);
            fresh
                .authorize(&p.attempt.assignment, &p.policy, at)
                .unwrap();
            let mut reopened = Store::open(&p.store.path).unwrap();
            let q: ClaudeQuota = reopened
                .merge_provider_snapshot("anthropic", &p.discovery.account, |old| {
                    Ok(fresh.merge(old, at))
                })
                .unwrap();
            assert_eq!(
                q.authorize(&p.attempt.assignment, &p.policy, at).is_ok(),
                h >= 168,
                "{problem}, hour {h}"
            );
            if h < 168 {
                assert_eq!(q.rejection_expires_ms, Some(origin + 168 * hour));
            }
        }
    }
}
#[test]
fn expired_overage_requires_explicit_new_evidence() {
    let p = Project::new();
    let at = now().unwrap();
    let mut old = p.discovery.quota.clone();
    old.overage.as_mut().unwrap().disabled = false;
    old.rejection_expires_ms = Some(at - 1);
    let mut missing = p.discovery.quota.clone();
    missing.overage = None;
    let still_unknown = missing.merge(Some(old), at);
    assert_eq!(still_unknown.rejection_expires_ms, Some(at - 1));
    assert!(still_unknown
        .authorize(&p.attempt.assignment, &p.policy, at)
        .is_err());
    let clear = p.discovery.quota.clone().merge(Some(still_unknown), at);
    clear
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap();
    // A genuinely new rejection must still establish a new deadline.
    let mut fresh_rejection = p.discovery.quota.clone();
    fresh_rejection.overage.as_mut().unwrap().disabled = false;
    let rejected = fresh_rejection.merge(Some(clear), at);
    assert!(rejected.rejection_expires_ms.unwrap() > at);
    assert!(rejected
        .authorize(&p.attempt.assignment, &p.policy, at)
        .is_err());
}
#[test]
fn expired_file_authorization_stops_before_tool_reply() {
    for expired_overage in [false, true] {
        let mut p = Project::new();
        let mut s = p.connect();
        s.start_turn(&mut p.store, "write").unwrap();
        // Equivalent to elapsed time without new provider evidence, without a
        // minute-long test or any product-wide turn deadline.
        if expired_overage {
            s.state.quota.overage.as_mut().unwrap().observed_ms = now().unwrap() - 60_001;
        } else {
            for q in &mut s.state.quota.observations {
                q.observed_ms = now().unwrap() - 60_001;
            }
        }
        completed(&mut s, &mut p.store);
        assert_eq!(s.state.turn_status, Some(TurnStatus::Interrupted));
        assert_eq!(
            p.store.attempt(p.attempt.id).unwrap().stop_requested,
            Some(Outcome::Fallback)
        );
        assert!(s.close(&mut p.store).unwrap().confirmed());
        assert!(!p.task.workspace.join("result.txt").exists());
        assert_eq!(
            fs::read_to_string(p.root.path().join("stop-before-interrupt")).unwrap(),
            "True"
        );
        let reply: Value =
            serde_json::from_slice(&fs::read(p.root.path().join("tool-reply")).unwrap()).unwrap();
        assert_eq!(
            reply.pointer("/response/response/mcp_response/result/isError"),
            Some(&json!(true))
        );
        assert!(p.store.report(p.task.id).unwrap().tokens.incomplete);
    }
}

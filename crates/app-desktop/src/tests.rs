#[path = "bremen01_tests.rs"]
mod bremen01;
use super::*;
use crate::host::app_host::ProjectPreferences;
use crate::test_support as support;
use app_core::interactive::{Action, Snapshot};
use app_core::orchestration as flow;
use app_core::CrewRevision;
use app_core::CrewSelection;
use app_core::RoleBinding;
use app_core::RoleDefinition;
use app_core::RoleRef;
use app_core::{
    Assignment, Attempt, Billing, CompositionKind, Cost, CostBasis, Effort, EffortSupport,
    ExecutionPreferences, ExecutionSelection, LimitChoice, ModelId, NativePlanStatus, Outcome,
    Preference, Purpose, RoleRevision, RoleSymbol, Speed, StaleMessageQuestion, StopEvidence,
    TaskState, UnavailableSpeed, Usage,
};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use support::{Project, Provider as FixtureProvider};

#[path = "cli_checks_tests.rs"]
mod cli_checks;

#[path = "quota_tests.rs"]
mod quotas;

#[path = "account_tests.rs"]
mod accounts;
#[path = "notification_tests.rs"]
mod notifications;
#[path = "recommendation_tests.rs"]
mod recommendations;

fn create_selected_task(
    host: &mut AppHost,
    project: Option<PathBuf>,
    base: String,
    selection: CrewSelection,
    request: String,
) -> Result<Value> {
    let pending = host.create_task(project, base, request, vec![], selection)?;
    let completed = host.finish_creation(pending["operation_id"].as_str().unwrap(), true)?;
    ensure!(completed["state"] == "ready", "{completed}");
    Ok(completed["result"].clone())
}

fn fixture() -> Result<(Project, AppHost)> {
    quota_fixture("", BTreeMap::new())
}
// Writer lifecycle cases use Chat, whose model retains workspace write access.
fn chat_fixture() -> Result<(Project, AppHost)> {
    let (p, host) = fixture()?;
    rusqlite::Connection::open(&p.db)?.execute(
        "INSERT INTO task_details(task_id,chat) VALUES(?1,1) ON CONFLICT(task_id) DO UPDATE SET chat=1",
        [p.task.id],
    )?;
    Ok((p, host))
}
fn quota_fixture(mode: &str, limits: BTreeMap<String, f64>) -> Result<(Project, AppHost)> {
    let mut p = Project::try_new()?;
    let client = p.fixture(FixtureProvider::Codex)?;
    p.mode(FixtureProvider::Codex, mode)?;
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::Connect {
        client: Client::new(Provider::Codex, client.executable),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.0,
        limits,
    })?;
    for member in host.store.default_crew()?.config.roles {
        let role = host.store.role_revision(member.definition.unwrap())?;
        let mut definition = role.definition;
        definition.model = Some(host.settings.runtime.catalog[0].model.clone());
        definition.effort = Some("high".into());
        host.dispatch(Request::UpdateRole {
            expected: role.reference,
            definition,
        })?;
    }
    p.pin_fixture_team(host.store.default_crew()?.reference)?;
    host.dispatch(Request::PrepareTask { task_id: p.task.id })?;
    Ok((p, host))
}
fn snapshot(host: &AppHost) -> Result<Snapshot> {
    host.views.last().unwrap().1.snapshot()
}
fn apply(host: &mut AppHost, action: Action) -> Result<Value> {
    host.dispatch(Request::Action {
        task_id: host.views.last().unwrap().0,
        action,
    })
}
fn run(host: &mut AppHost) -> Result<()> {
    let s = snapshot(host)?;
    apply(
        host,
        Action::Run {
            session: s.session,
            revision: s.revision,
            workflow_revision: s.workflow_revision,
        },
    )?;
    Ok(())
}
fn respond(host: &mut AppHost, s: &Snapshot) -> Result<Value> {
    apply(
        host,
        Action::Respond {
            session: s.session.clone(),
            revision: s.revision,
            request_id: s.pending.as_ref().unwrap().id,
            accept: true,
        },
    )
}
// These deadlines only stop a hung test; a passing run returns as soon as the
// state is reached. Fifteen seconds expired under a loaded parallel check.
fn approve_fixture_file(host: &mut AppHost) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut last_request = None;
    loop {
        let state = snapshot(host)?;
        // A limit now waits for the reset instead of stopping.
        if !state.running || state.waiting_until.is_some() {
            return Ok(());
        }
        if let Some(request) = &state.pending {
            if Some(request.id) != last_request {
                ensure!(
                    request.kind == "codex_approval"
                        && request.detail["method"] == "item/fileChange/requestApproval",
                    "unexpected fixture request: {request:?}"
                );
                respond(host, &state)?;
                last_request = Some(request.id);
            }
        }
        ensure!(Instant::now() < deadline, "unexpected state: {state:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// Stopped, or waiting for a usage reset with no process running.
fn settled(s: &Snapshot) -> bool {
    !s.running || s.waiting_until.is_some()
}

fn wait(host: &AppHost, predicate: impl Fn(&Snapshot) -> bool) -> Result<Snapshot> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let s = snapshot(host)?;
        if predicate(&s) {
            return Ok(s);
        }
        ensure!(Instant::now() < deadline, "unexpected state: {s:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn response(p: &Project, _host: &AppHost, action: flow::Action) -> Result<()> {
    let (text, finish) = match action {
        flow::Action::Ask { question } => (question, false),
        flow::Action::Complete => ("로컬 앱 실행 확인".into(), true),
        _ => anyhow::bail!("Unexpected fixture action"),
    };
    p.mode(FixtureProvider::Codex, "workflow")?;
    fs::write(
        p.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!({"text":text,"finish":finish}))?,
    )?;
    Ok(())
}
/// A Codex native command behind a host approval; the task completes when
/// it ends. The fixture keeps reading the protocol while the command runs, so
/// cancellation terminates it.
fn command(p: &Project, host: &AppHost, code: &str) -> Result<()> {
    response(p, host, flow::Action::Complete)?;
    let path = p.root.path().join("codex/workflow.json");
    let mut payload: Value = serde_json::from_slice(&fs::read(&path)?)?;
    payload["native_commands"] = json!([["/usr/bin/python3", "-c", code]]);
    payload["approval"] = json!({"method":"item/commandExecution/requestApproval"});
    payload["detach"] = json!(true);
    payload["finish"] = json!(!host.store.is_standalone_chat(p.task.id)?);
    fs::write(path, serde_json::to_vec(&payload)?)?;
    Ok(())
}

// SQLite treats a database as abandoned once it can lock the file exclusively,
// and the last connection to close then checkpoints and truncates or deletes
// the WAL. Closing any descriptor of a file releases every POSIX lock this
// process holds on it, so the host must never open a database outside SQLite
// while a store in this process holds it: a provider or tool exiting would
// otherwise cut the WAL away under the open connections, which then fail
// their reads with short reads or stale pages.
#[test]
fn an_open_app_host_keeps_its_database_locked_against_other_processes() -> Result<()> {
    let (p, mut host) = fixture()?;
    let takeover = std::process::Command::new("/usr/bin/python3")
        .args([
            "-c",
            "import sqlite3,sys\nc=sqlite3.connect(sys.argv[1],timeout=1)\nc.execute('PRAGMA locking_mode=EXCLUSIVE')\ntry:\n c.execute('BEGIN IMMEDIATE');c.execute('SELECT count(*) FROM tasks').fetchone();print('took over')\nexcept sqlite3.OperationalError as e:\n print('refused',e)",
        ])
        .arg(&p.db)
        .output()?;
    ensure!(takeover.status.success(), "{takeover:?}");
    assert!(
        String::from_utf8_lossy(&takeover.stdout).starts_with("refused"),
        "another process locked the open store: {takeover:?}"
    );
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn settings_tasks_and_teams_survive_restart_without_execution() -> Result<()> {
    let (p, mut host) = fixture()?;
    assert!(AppHost::open(p.root.path()).is_err());
    let configured = host.store.default_crew()?;
    assert!(configured.config.roles.iter().all(|r| r
        .execution
        .model
        .as_ref()
        .is_some_and(|m| matches!(m, Preference::Fixed(_)))));
    let crew = host.store.default_crew()?.reference;
    init_creation_project(&p)?;
    let view = create_selected_task(
        &mut host,
        Some(p.workspace.clone()),
        "HEAD".into(),
        CrewSelection::Saved { crew },
        "A saved task".into(),
    )?;
    let id = view["task_id"].as_i64().unwrap();
    // Sending a new request runs it; the offline peer has no reply prepared.
    assert!(view["run_error"].is_null());
    approve_fixture_file(&mut host)?;
    wait(&host, |s| !s.running)?;
    let attempts = host.store.report(id)?.attempts.len();
    assert!(attempts > 0);
    host.dispatch(Request::CopyCrew {
        source: crew,
        name: "Another crew".into(),
    })?;
    let copied = host
        .store
        .saved_crews()?
        .into_iter()
        .find(|t| t.config.name == "Another crew")
        .unwrap();
    host.store.set_default_crew(copied.reference.id)?;
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut invalid = lead.definition;
    invalid.effort = Some("unsupported".into());
    assert!(host
        .dispatch(Request::UpdateRole {
            expected: lead.reference,
            definition: invalid
        })
        .is_err());
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut reopened = AppHost::open(p.root.path())?;
    assert_eq!(reopened.store.default_crew()?.reference, copied.reference);
    assert_eq!(reopened.settings.runtime.clients.len(), 1);
    assert_eq!(
        reopened.settings.projects,
        vec![p.workspace.canonicalize()?]
    );
    reopened.dispatch(Request::OpenTask { task_id: id })?;
    // Reopening the app never runs a task again.
    assert!(!snapshot(&reopened)?.running);
    assert_eq!(reopened.store.report(id)?.attempts.len(), attempts);
    // Exclusive cursor pagination neither repeats nor omits task IDs.
    for n in 0..53 {
        reopened
            .store
            .create_task(&format!("Task {n}"), &p.workspace)?;
    }
    let first = reopened.dispatch(Request::Home { before: None })?;
    assert_eq!(first["tasks"].as_array().unwrap().len(), 50);
    let before = first["tasks"][49]["id"].as_i64().unwrap();
    let second = reopened.dispatch(Request::Home {
        before: Some(before),
    })?;
    assert_eq!(second["tasks"].as_array().unwrap().len(), 5);
    assert!(second["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["id"].as_i64().unwrap() < before));
    Ok(())
}

#[test]
fn project_preferences_preserve_tasks_menu_and_history_across_restart() -> Result<()> {
    let (p, mut host) = fixture()?;
    let project = p.workspace.canonicalize()?;
    let key = project.to_str().unwrap();
    host.settings.projects = vec![project.clone()];
    let before = host.home(None)?;
    let timeline = host.current(host.views.last().unwrap().0, None, None)?["thread"].clone();
    let renamed = project_edit_test(
        &mut host,
        ProjectEdit::RenameProject {
            project: project.clone(),
            name: Some("  내 프로젝트  ".into()),
        },
    )?;
    assert_eq!(
        renamed["project_preferences"][key]["display_name"],
        "내 프로젝트"
    );
    assert_eq!(renamed["project_preferences"][key]["hidden"], false);
    let hidden = project_edit_test(
        &mut host,
        ProjectEdit::SetProjectHidden {
            project: project.clone(),
            hidden: true,
        },
    )?;
    for field in ["tasks", "projects", "response_needed"] {
        assert_eq!(hidden[field], before[field]);
    }
    assert_eq!(
        host.current(host.views.last().unwrap().0, None, None)?["thread"],
        timeline
    );
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut host = AppHost::open(p.root.path())?;
    let reopened = host.home(None)?;
    assert_eq!(
        reopened["project_preferences"],
        hidden["project_preferences"]
    );
    // An older task page still receives the full project preferences.
    assert_eq!(
        host.home(Some(1))?["project_preferences"],
        hidden["project_preferences"]
    );
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert_eq!(
        host.current(host.views.last().unwrap().0, None, None)?["thread"],
        timeline
    );
    assert_eq!(host.home(None)?["project_preferences"][key]["hidden"], true);
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    for name in [Some(" \n\t".into()), None] {
        project_edit_test(
            &mut host,
            ProjectEdit::RenameProject {
                project: project.clone(),
                name: Some("Name".into()),
            },
        )?;
        let cleared = project_edit_test(
            &mut host,
            ProjectEdit::RenameProject {
                project: project.clone(),
                name,
            },
        )?;
        assert!(cleared["project_preferences"][key]["display_name"].is_null());
        assert_eq!(cleared["project_preferences"][key]["hidden"], true);
    }
    let revealed = project_edit_test(
        &mut host,
        ProjectEdit::SetProjectHidden {
            project,
            hidden: false,
        },
    )?;
    assert_eq!(revealed["project_preferences"], json!({}));
    assert_eq!(revealed["projects"], before["projects"]);
    Ok(())
}

#[test]
fn project_preferences_load_legacy_settings_and_edit_unavailable_folders_atomically() -> Result<()>
{
    let root = tempfile::tempdir()?;
    let mut legacy = serde_json::to_value(Settings::default())?;
    legacy
        .as_object_mut()
        .unwrap()
        .remove("project_preferences");
    fs::write(
        root.path().join("settings.json"),
        serde_json::to_vec(&legacy)?,
    )?;
    let mut host = AppHost::open(root.path())?;
    assert_eq!(host.home(None)?["project_preferences"], json!({}));
    let project = root.path().join("unavailable");
    let key = project.to_str().unwrap();
    let home = project_edit_test(
        &mut host,
        ProjectEdit::RenameProject {
            project: project.clone(),
            name: Some("Saved name".into()),
        },
    )?;
    assert_eq!(
        home["project_preferences"][key]["display_name"],
        "Saved name"
    );
    assert_eq!(home["projects"], json!([]));
    assert!(!project.exists());
    assert!(project_edit_test(
        &mut host,
        ProjectEdit::SetProjectHidden {
            project: "relative".into(),
            hidden: true
        }
    )
    .is_err());
    // A failed settings replacement must not change the in-memory preferences.
    fs::remove_file(root.path().join("settings.json"))?;
    fs::create_dir(root.path().join("settings.json"))?;
    assert!(project_edit_test(
        &mut host,
        ProjectEdit::SetProjectHidden {
            project,
            hidden: true
        }
    )
    .is_err());
    assert_eq!(
        host.home(None)?["project_preferences"],
        home["project_preferences"]
    );
    Ok(())
}

#[test]
fn reopening_finds_a_deleted_project_without_losing_its_task() -> Result<()> {
    let data = tempfile::tempdir()?;
    let projects = tempfile::tempdir()?;
    let root = projects.path().canonicalize()?;
    let missing = root.join("old-prototype");
    {
        let mut host = AppHost::open(data.path())?;
        for name in ["one", "old-prototype", "two"] {
            let path = root.join(name);
            fs::create_dir(&path)?;
            host.store.create_task(name, &path)?;
            host.settings.projects.push(path);
        }
        host.save_settings(&host.settings)?;
    }
    fs::remove_dir(&missing)?;
    let mut host = AppHost::open(data.path())?;
    let home = probed_home(&host, None)?;
    assert_eq!(home["folder_missing"], json!([missing]));
    assert!(home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["project"] == json!(missing)));
    fs::create_dir(&missing)?;
    assert_eq!(probed_home(&host, None)?["folder_missing"], json!([]));

    // A later move must be detected even after a successful probe.
    let moved = root.join("moved");
    fs::rename(&missing, &moved)?;
    assert_eq!(
        probed_home(&host, None)?["folder_missing"],
        json!([missing])
    );
    host.dispatch(Request::RelocateProject {
        project: missing.clone(),
        to: moved.clone(),
    })?;
    drop(host);
    let reopened = AppHost::open(data.path())?;
    let home = probed_home(&reopened, None)?;
    let projects = home["projects"].as_array().unwrap();
    assert!(projects.contains(&json!(moved)) && !projects.contains(&json!(missing)));
    assert!(home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["project"] == json!(missing)));
    Ok(())
}

#[test]
fn home_lists_saved_project_folders_that_are_gone() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let folders = tempfile::tempdir()?;
    let folders = folders.path().canonicalize()?;
    let present = folders.join("present");
    let deleted = folders.join("deleted");
    let file = folders.join("file");
    let named = folders.join("named");
    let locked = folders.join("locked");
    let behind_lock = locked.join("project");
    fs::create_dir(&present)?;
    fs::write(&file, "")?;
    fs::create_dir_all(&behind_lock)?;
    host.settings.projects = vec![
        present,
        deleted.clone(),
        file.clone(),
        behind_lock,
        host.directory.join("chats").join("gone"),
    ];
    for path in [&deleted, &named] {
        host.settings.project_preferences.insert(
            path.clone(),
            ProjectPreferences {
                display_name: Some("Named".into()),
                hidden: false,
                who: None,
            },
        );
    }
    // A lookup macOS or the file system refuses is not a missing folder.
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000))?;
    let home = probed_home(&host, None);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755))?;
    assert_eq!(home?["folder_missing"], json!([deleted, file, named]));
    fs::create_dir(&deleted)?;
    // An older page checks the same saved folders again.
    assert_eq!(
        probed_home(&host, Some(1))?["folder_missing"],
        json!([file, named])
    );
    Ok(())
}

/// Home once the folder check it asks for has finished.
fn probed_home(host: &AppHost, before: Option<i64>) -> Result<Value> {
    host.home(before)?;
    host.folder_probe.wait();
    host.home(before)
}

#[test]
fn a_folder_check_that_hangs_never_holds_home() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let folders = tempfile::tempdir()?;
    let [kept, gone] = ["kept", "gone"].map(|name| folders.path().join(name));
    host.settings.projects = vec![kept, gone.clone()];
    // Each stat says it started, then waits until the test drops `release`,
    // as on a dropped volume.
    let (release, hold) = mpsc::channel::<()>();
    let (started, stat_started) = mpsc::channel::<()>();
    let hold = Mutex::new(hold);
    let (stats, notices) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (counted, noticed) = (stats.clone(), notices.clone());
    host.folder_probe = crate::folder_probe::FolderProbe::new(
        move |path| {
            let _ = started.send(());
            let _ = hold.lock().unwrap().recv();
            counted.fetch_add(1, Ordering::SeqCst);
            path.ends_with("gone")
        },
        move || {
            noticed.fetch_add(1, Ordering::SeqCst);
        },
    );
    // Home answers while the stat hangs and lists no folder it has not seen.
    // The later requests wait until the first pass is inside its stat, so
    // they arrive during that pass and not before it starts.
    for request in 0..3 {
        let home = host.dispatch(Request::Home { before: None })?;
        assert_eq!(home["folder_missing"], json!([]));
        if request == 0 {
            stat_started.recv()?;
        }
    }
    drop(release);
    host.folder_probe.wait();
    // The requests during the first pass ran one more pass, not three.
    assert_eq!(stats.load(Ordering::SeqCst), 4);
    assert_eq!(notices.load(Ordering::SeqCst), 1);
    assert_eq!(host.home(None)?["folder_missing"], json!([gone]));
    // A pass that finds the same folders sends no notice.
    host.folder_probe.wait();
    assert_eq!(notices.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn relocating_a_project_moves_its_settings_but_not_its_tasks() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(&root.path().canonicalize()?)?;
    fs::create_dir_all(host.directory.join("chats"))?;
    let folders = tempfile::tempdir()?;
    let folders = folders.path().canonicalize()?;
    let [first, old, moved, named_only, elsewhere] =
        ["first", "old", "moved", "named-only", "elsewhere"].map(|name| folders.join(name));
    for path in [&first, &old, &moved, &elsewhere] {
        fs::create_dir(path)?;
    }
    let task = host.store.create_task("Old task", &old)?;
    fs::remove_dir(&old)?;
    let mut next = host.settings.clone();
    next.projects = vec![first.clone(), old.clone(), moved.clone()];
    next.new_task_defaults.project = Some(old.clone());
    let named = |name: &str| ProjectPreferences {
        display_name: Some(name.into()),
        hidden: false,
        who: None,
    };
    next.project_preferences.insert(old.clone(), named("Old"));
    next.project_preferences
        .insert(named_only.clone(), named("Only named"));
    next.project_preferences
        .insert(elsewhere.clone(), named("Elsewhere"));
    host.save_settings(&next)?;
    host.replace_settings(next)?;
    let relocate = |project: &Path, to: &Path| Request::RelocateProject {
        project: project.into(),
        to: to.into(),
    };

    for (project, to, error) in [
        (
            folders.join("unknown"),
            moved.clone(),
            "no longer in the list",
        ),
        (old.clone(), folders.join("absent"), "a folder that exists"),
        (old.clone(), file_in(&folders)?, "a folder that exists"),
        (
            old.clone(),
            host.directory.join("chats"),
            "outside Bremen's data",
        ),
    ] {
        let failure = host.dispatch(relocate(&project, &to)).unwrap_err();
        assert!(format!("{failure:#}").contains(error), "{failure:#}");
    }
    let home = host.dispatch(relocate(&old, &moved))?;
    // The old entry keeps its place, and `moved` is not listed twice.
    assert_eq!(home["projects"], json!([first, moved]));
    assert_eq!(home["new_task_defaults"]["project"], json!(moved));
    let key = |path: &Path| path.to_str().unwrap().to_owned();
    assert_eq!(
        home["project_preferences"][key(&moved)]["display_name"],
        "Old"
    );
    // The task still records the old folder, which keeps its name.
    assert_eq!(
        home["project_preferences"][key(&old)]["display_name"],
        "Old"
    );
    assert_eq!(home["tasks"][0]["id"], task.id);
    assert_eq!(home["tasks"][0]["project"], json!(old));
    assert_eq!(
        probed_home(&host, None)?["folder_missing"],
        json!([named_only, old])
    );
    // A folder with its own preferences keeps them, and a project known only
    // by its preferences joins the front of the list.
    let home = host.dispatch(relocate(&named_only, &elsewhere))?;
    assert_eq!(home["projects"], json!([elsewhere, first, moved]));
    assert_eq!(
        home["project_preferences"][key(&elsewhere)]["display_name"],
        "Elsewhere"
    );
    // A folder that came back at the same path keeps its place.
    let home = host.dispatch(relocate(&first, &first))?;
    assert_eq!(home["projects"], json!([elsewhere, first, moved]));

    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let host = AppHost::open(root.path())?;
    assert_eq!(
        host.settings.projects,
        vec![elsewhere, first, moved.clone()]
    );
    assert_eq!(host.settings.new_task_defaults.project, Some(moved));
    Ok(())
}

fn file_in(folder: &Path) -> Result<PathBuf> {
    let file = folder.join("a-file");
    fs::write(&file, "")?;
    Ok(file)
}

#[test]
fn removing_a_project_keeps_its_preferences_and_tasks() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let folders = tempfile::tempdir()?;
    let folders = folders.path().canonicalize()?;
    let [kept, gone] = ["kept", "gone"].map(|name| folders.join(name));
    fs::create_dir(&gone)?;
    let task = host.store.create_task("Gone task", &gone)?;
    fs::remove_dir(&gone)?;
    let mut next = host.settings.clone();
    next.projects = vec![gone.clone(), kept.clone()];
    next.new_task_defaults.project = Some(gone.clone());
    next.project_preferences.insert(
        gone.clone(),
        ProjectPreferences {
            display_name: Some("Gone".into()),
            hidden: false,
            who: None,
        },
    );
    host.save_settings(&next)?;
    host.replace_settings(next)?;
    let remove = || Request::RemoveProject {
        project: gone.clone(),
    };
    let home = host.dispatch(remove())?;
    assert_eq!(home["projects"], json!([kept]));
    assert!(home["new_task_defaults"]["project"].is_null());
    let key = gone.to_str().unwrap();
    assert_eq!(home["project_preferences"][key]["display_name"], "Gone");
    assert_eq!(
        probed_home(&host, None)?["folder_missing"],
        json!([gone, kept])
    );
    assert_eq!(home["tasks"][0]["id"], task.id);
    // Removing it again changes nothing.
    assert_eq!(host.dispatch(remove())?["projects"], home["projects"]);

    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let host = AppHost::open(root.path())?;
    assert_eq!(host.settings.projects, vec![kept]);
    assert_eq!(host.settings.new_task_defaults.project, None);
    assert!(host.settings.project_preferences.contains_key(&gone));
    Ok(())
}

#[test]
fn shutdown_status_counts_detached_approval_beyond_the_home_page() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "pass")?;
    assert_eq!(
        host.dispatch(Request::ShutdownStatus {})?["running_tasks"],
        0
    );
    run(&mut host)?;
    wait(&host, |s| s.running && s.pending.is_some())?;
    let current = host.home(None)?;
    assert_eq!(current["tasks"][0]["status"]["kind"], "response_needed");
    for _ in 0..51 {
        host.store.create_task("Newer task", &p.workspace)?;
    }
    let home = host.home(None)?;
    assert_eq!(home["tasks"].as_array().unwrap().len(), 50);
    assert!(!home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == p.task.id));
    host.dispatch(Request::Detach {})?;
    let before = serde_json::to_value(host.store.workflow(p.task.id)?)?;
    for _ in 0..2 {
        let status = host.dispatch(Request::ShutdownStatus {})?;
        assert_eq!(
            status,
            json!({"running_tasks":1,"creating_task":false,"connecting":false})
        );
    }
    assert_eq!(
        serde_json::to_value(host.store.workflow(p.task.id)?)?,
        before
    );
    assert!(host.runtime.has_active_work());
    host.dispatch(Request::Shutdown {})?;
    assert_eq!(host.runtime.active_task_count(), 0);
    Ok(())
}

#[test]
fn detached_approval_requires_new_session_and_shutdown_stops_hidden_writer() -> Result<()> {
    let (p, mut host) = chat_fixture()?;
    command(&p, &host, "import time; open('started','w').close(); time.sleep(2); open('late-write','w').close(); time.sleep(30)")?;
    run(&mut host)?;
    let old = wait(&host, |s| s.pending.is_some())?;
    host.dispatch(Request::Detach {})?;
    assert!(host.runtime.has_active_work());
    assert!(host
        .dispatch(Request::Connect {
            client: host.settings.runtime.clients[0].clone(),
            workspace: Some(p.workspace.clone()),
            max_percent: 90.0,
            limits: BTreeMap::new(),
        })
        .is_err());
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    let fresh = snapshot(&host)?;
    assert_ne!(old.session, fresh.session);
    assert_eq!(
        old.pending.as_ref().unwrap().id,
        fresh.pending.as_ref().unwrap().id
    );
    assert!(respond(&mut host, &old).is_err());
    assert!(host
        .dispatch(Request::Poll {
            task_id: p.task.id,
            session: old.session,
            since_revision: None,
            report_revision: None,
        })
        .is_err());
    respond(&mut host, &fresh)?;
    let end = Instant::now() + Duration::from_secs(10);
    while !p.workspace.join("started").exists() {
        ensure!(Instant::now() < end, "writer did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    host.dispatch(Request::Detach {})?;
    host.dispatch(Request::Shutdown {})?;
    assert!(!host.runtime.has_active_work());
    let report = host.store.report(p.task.id)?;
    let stop = report.attempts[0].attempt.stop.as_ref().unwrap();
    assert!(stop.owned_processes_stopped);
    assert!(stop.confirmed());
    assert!(!stop.external_writers_stopped);
    drop(host);
    std::thread::sleep(Duration::from_millis(2200));
    assert!(!p.workspace.join("late-write").exists());
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert!(!snapshot(&host)?.running);
    assert!(snapshot(&host)?.recovery.is_none());
    assert_eq!(host.store.report(p.task.id)?.attempts.len(), 1);
    Ok(())
}

#[test]
fn shutdown_ends_a_turn_the_provider_never_stops() -> Result<()> {
    let (p, mut host) = fixture()?;
    response(&p, &host, flow::Action::Complete)?;
    let plan = p.root.path().join("codex/workflow.json");
    let mut payload: Value = serde_json::from_slice(&fs::read(&plan)?)?;
    // The fixture blocks before reading the interrupt and is never released.
    payload["wait_before_complete"] = json!(true);
    fs::write(plan, serde_json::to_vec(&payload)?)?;
    app_core::shorten_deadlines();
    run(&mut host)?;
    wait(&host, |_| p.root.path().join("codex/turn-ready").exists())?;
    let (done, ended) = std::sync::mpsc::channel();
    let quit = std::thread::spawn(move || {
        let result = host.dispatch(Request::Shutdown {}).map(|_| ());
        let _ = done.send(());
        (host, result)
    });
    // The stop wait, the group stop and the workspace scan.
    let stopped = ended.recv_timeout(Duration::from_secs(60)).is_ok();
    if !stopped {
        // Release the fixture so a failing run does not leave it behind.
        fs::write(p.root.path().join("codex/turn-release"), "release")?;
    }
    ensure!(stopped, "shutdown kept waiting for the provider");
    let (host, result) = quit.join().unwrap();
    result?;
    assert!(!host.runtime.has_active_work());
    let attempt = host.store.report(p.task.id)?.attempts.remove(0).attempt;
    assert_eq!(attempt.outcome, Some(Outcome::Cancelled));
    let stop = attempt.stop.unwrap();
    assert!(stop.confirmed(), "{stop:?}");
    assert!(
        stop.detail
            .contains("had its working directory or an open file under"),
        "{}",
        stop.detail
    );
    Ok(())
}

#[test]
fn failed_shutdown_keeps_claim_and_retries_persistence() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "print('check')")?;
    run(&mut host)?;
    wait(&host, |s| s.pending.is_some())?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER reject_cancel BEFORE INSERT ON events WHEN NEW.kind='stop_requested' BEGIN SELECT RAISE(FAIL,'injected'); END;")?;
    assert!(host.dispatch(Request::Shutdown {}).is_err());
    assert!(AppHost::open(p.root.path()).is_err());
    assert!(!snapshot(&host)?.running);
    assert!(host.runtime.has_active_work()); // Cancellation still needs saving.
    assert!(host
        .dispatch(Request::OpenTask { task_id: p.task.id })
        .is_err());
    db.execute_batch("DROP TRIGGER reject_cancel;")?;
    host.dispatch(Request::Shutdown {})?;
    // The joined worker can no longer finish the attempt; the retried shutdown
    // persists the cancellation and recovery settles the owned process later.
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Stopping);
    let attempt = host.store.report(p.task.id)?.attempts.remove(0).attempt;
    assert_eq!(attempt.stop_requested, Some(Outcome::Cancelled));
    Ok(())
}

#[test]
fn followup_is_persisted_and_cancel_survives_restart() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "print('check')")?;
    run(&mut host)?;
    let s = wait(&host, |s| s.pending.is_some())?;
    apply(
        &mut host,
        Action::Message {
            session: s.session,
            message_id: "native-followup".into(),
            text: "Use the new direction".into(),
            reply_to: None,
            to_attempt: None,
            queue: false,
        },
    )?;
    let s = snapshot(&host)?;
    apply(
        &mut host,
        Action::Cancel {
            session: s.session,
            revision: s.revision,
            workflow_revision: Some(s.workflow_revision),
            owner: s.recovery,
        },
    )?;
    wait(&host, |s| !s.running)?;
    drop(host);
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert!(!snapshot(&host)?.running);
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
    let messages = host.store.user_messages(p.task.id, 0, 10)?;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text, "Use the new direction");
    Ok(())
}

#[test]
fn worktree_creation_preserves_dirty_project() -> Result<()> {
    let (p, mut host) = fixture()?;
    for args in [
        &["init", "-q"][..],
        &["config", "user.name", "Fixture"],
        &["config", "user.email", "fixture@example.test"],
    ] {
        ensure!(
            std::process::Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&p.workspace)
                .args(args)
                .status()?
                .success(),
            "git setup"
        );
    }
    fs::write(p.workspace.join("file"), "original")?;
    for args in [&["add", "file"][..], &["commit", "-qm", "fixture"]] {
        ensure!(
            std::process::Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&p.workspace)
                .args(args)
                .status()?
                .success(),
            "git commit"
        );
    }
    fs::write(p.workspace.join("file"), "dirty")?;
    let crew = host.store.default_crew()?.reference;
    let value = create_selected_task(
        &mut host,
        Some(p.workspace.clone()),
        "HEAD".into(),
        CrewSelection::Saved { crew },
        "Work separately".into(),
    )?;
    let task = host.store.task(value["task_id"].as_i64().unwrap())?;
    assert_ne!(task.workspace, p.workspace);
    assert_eq!(fs::read_to_string(task.workspace.join("file"))?, "original");
    assert_eq!(fs::read_to_string(p.workspace.join("file"))?, "dirty");
    approve_fixture_file(&mut host)?;
    wait(&host, |s| !s.running)?;
    assert_eq!(fs::read_to_string(p.workspace.join("file"))?, "dirty");
    Ok(())
}

#[test]
#[ignore = "creates a retained, offline-only data directory for native UI inspection"]
fn native_ui_fixture() -> Result<()> {
    let (p, host) = chat_fixture()?;
    command(
        &p,
        &host,
        "import time; open('started','w').close(); time.sleep(60); open('late-write','w').close()",
    )?;
    drop(host);
    println!("DESKTOP_APP_DATA={}", p.root.keep().display());
    Ok(())
}

/// A retained data directory for checking the web screens: a finished task
/// with its thread, a chat, and a task waiting on an approval, all run by the
/// offline fixture CLI.
#[test]
#[ignore = "creates a retained, offline-only data directory for web UI inspection"]
fn web_ui_fixture() -> Result<()> {
    let (p, mut host) = fixture()?;
    run(&mut host)?;
    approve_fixture_file(&mut host)?;
    let creation = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: lead_alone(&host)?,
        request: "Discuss the release notes".into(),
        attachments: Vec::new(),
    })?;
    let operation = creation["operation_id"]
        .as_str()
        .expect("a new task reply names its creation");
    let created = host.finish_creation(operation, true)?;
    ensure!(created["state"] == "ready", "{created}");
    approve_fixture_file(&mut host)?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    command(&p, &host, "import time; time.sleep(600)")?;
    let s = snapshot(&host)?;
    apply(
        &mut host,
        Action::Message {
            session: s.session,
            message_id: "web-ui-fixture".into(),
            text: "Run it once more".into(),
            reply_to: None,
            to_attempt: None,
            queue: false,
        },
    )?;
    wait(&host, |s| s.pending.is_some())?;
    drop(host);
    println!("DESKTOP_APP_DATA={}", p.root.keep().display());
    Ok(())
}

/// A retained data directory for the Settings, Teams and limit screens: a task
/// paused at a usage limit with a second connected provider to switch to, and a
/// chat to archive or trash, all run by the offline fixture CLIs.
#[test]
#[ignore = "creates a retained, offline-only data directory for web UI inspection"]
fn web_ui_limit_fixture() -> Result<()> {
    let (p, mut host) = fixture()?;
    let other = p.fixture(FixtureProvider::Claude)?;
    host.dispatch(Request::Connect {
        client: other.configured(),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.0,
        limits: BTreeMap::new(),
    })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    wait(&host, |s| s.waiting_until.is_some())?;
    p.mode(FixtureProvider::Codex, "")?;
    let creation = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: lead_alone(&host)?,
        request: "Discuss the release notes".into(),
        attachments: Vec::new(),
    })?;
    let operation = creation["operation_id"]
        .as_str()
        .expect("a new task reply names its creation");
    let created = host.finish_creation(operation, true)?;
    ensure!(created["state"] == "ready", "{created}");
    approve_fixture_file(&mut host)?;
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    println!("DESKTOP_APP_DATA={}", p.root.keep().display());
    Ok(())
}

// A page that tries every way out of the preview frame and prints what it found.
const IPC_PROBE: &str = r#"<!doctype html><title>IPC probe</title><h1>IPC probe</h1><pre id="out"></pre><script>
const lines = []; const log = (s) => { lines.push(s); document.getElementById("out").textContent = lines.join("\n"); };
const call = JSON.stringify({ cmd: "log", callback: 1, error: 2, payload: { text: "IPC-PROBE-REACHED" }, options: {}, __TAURI_INVOKE_KEY__: "guess" });
log("own __TAURI_INTERNALS__: " + typeof window.__TAURI_INTERNALS__);
try { log("parent __TAURI_INTERNALS__: " + typeof parent.__TAURI_INTERNALS__); } catch (e) { log("parent: blocked, " + e.name); }
try { const h = window.webkit?.messageHandlers?.ipc; log("webkit ipc handler: " + (h ? "present" : "absent")); if (h) { h.postMessage(call); log("posted the log command to the handler"); } } catch (e) { log("ipc handler: " + e); }
for (const url of ["ipc://localhost/log", "http://ipc.localhost/log"]) {
  fetch(url, { method: "POST", body: JSON.stringify({ text: "IPC-PROBE-REACHED" }), headers: { "Content-Type": "application/json", "Tauri-Callback": "1", "Tauri-Error": "2", "Tauri-Invoke-Key": "guess" } })
    .then((r) => log(url + ": status " + r.status), (e) => log(url + ": blocked, " + e.message));
}
try { localStorage.setItem("probe", "1"); log("storage: allowed"); } catch (e) { log("storage: blocked, " + e.name); }
try { top.location.href = "https://example.com/"; log("top navigation: no error"); } catch (e) { log("top navigation: blocked, " + e.name); }
</script>"#;

/// Panel screens on fixture data: a finished task whose roles wrote a page,
/// Markdown and a change to a tracked file, with a plan; and a task waiting on
/// a question whose choices show drafts. Prints `DESKTOP_APP_DATA`.
#[test]
#[ignore = "builds data for checking the panel screens by hand"]
fn web_panel_fixture() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let roles = host.store.roles()?;
    let selected: Vec<_> = ["Lead", "Coding", "Review"]
        .iter()
        .map(|name| {
            roles
                .iter()
                .find(|r| r.definition.name == *name)
                .unwrap()
                .reference
        })
        .collect();
    let mut tasks = Vec::new();
    for title in ["Panel fixture", "Draft question"] {
        tasks.push(host.store.create_git_task_with_roles(
            title,
            &p.workspace,
            "main",
            &selected,
            Some(selected[0].id),
        )?);
    }
    let crew = host.store.task_crew_revision(tasks[0].id)?;
    let coding = crew
        .config
        .roles
        .iter()
        .find(|r| r.name == "Coding")
        .unwrap()
        .id
        .clone();
    p.mode(FixtureProvider::Codex, "workflow")?;
    let workflow = p.root.path().join("codex/workflow.json");
    fs::write(
        &workflow,
        serde_json::to_vec(&json!([
            {"text":"Coding writes the probe page and notes, then Review reads them.", "calls":[
                {"name":"team_plan","arguments":{"goal":"Check the panel screens","items":[
                    {"id":"page","text":"Write the probe page","done":true,"role_id":coding},
                    {"id":"notes","text":"Write the notes","done":false,"running":true,"role_id":coding},
                    {"id":"review","text":"Review the change","done":false}],
                    "decisions":[{"text":"Previews stay inside the workspace","source_role_id":coding}]}},
                {"name":"team_call","arguments":{"role":"Coding","instructions":"Write probe.html.","purpose":"work"}}
            ]},
            {"text":"Added probe.html.", "write":{"path":"probe.html","content":IPC_PROBE},"preapproved":true},
            {"text":"Notes next.", "calls":[{"name":"team_call","arguments":{"role":"Coding","instructions":"Write notes.md.","purpose":"work"}}]},
            {"text":"Added notes.md.", "write":{"path":"notes.md","content":"# Notes\n\nThe preview reads **Markdown** with `code` and a list:\n\n- one\n- two\n"},"preapproved":true},
            {"text":"Review reads them.", "calls":[{"name":"team_call","arguments":{"role":"Review","instructions":"Read the change without editing files.","purpose":"read_only"}}]},
            {"text":"The files read as expected. See `probe.html:3` and notes.md."},
            {"text":"Done.", "calls":[{"name":"team_finish","arguments":{}}]}
        ]))?,
    )?;
    for task in &tasks {
        host.dispatch(Request::PrepareTask { task_id: task.id })?;
    }
    host.dispatch(Request::OpenTask {
        task_id: tasks[0].id,
    })?;
    run(&mut host)?;
    approve_fixture_file(&mut host)?;
    let idle = wait(&host, |s| !s.running)?;
    ensure!(
        tasks[0].workspace.join("probe.html").exists(),
        "Fixture role did not write: {idle:?}"
    );

    fs::write(
        &workflow,
        serde_json::to_vec(&json!([
            {"text":"Coding drafts two looks first.", "calls":[{"name":"team_call","arguments":{"role":"Coding","instructions":"Write draft-a.html.","purpose":"work"}}]},
            {"text":"Wrote the drafts.", "write":{"path":"draft-a.html","content":"<!doctype html><title>A</title><body style=\"margin:0;font:48px system-ui;background:#f3efe6\"><div style=\"padding:60px\"><h1>Paper card</h1><p>A wide page laid out at 1200px.</p><a href=\"draft-b.svg\">Link to draft B</a></div></body>"},"preapproved":true},
            {"text":"Draft B next.", "calls":[{"name":"team_call","arguments":{"role":"Coding","instructions":"Write draft-b.svg.","purpose":"work"}}]},
            {"text":"Wrote draft B.", "write":{"path":"draft-b.svg","content":"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 200 120\"><rect width=\"200\" height=\"120\" fill=\"#18191C\"/><circle cx=\"100\" cy=\"60\" r=\"30\" fill=\"#D9B26B\"/></svg>"},"preapproved":true},
            {"text":"Both drafts are ready.", "calls":[
                {"name":"team_ask","arguments":{"question":"Which look should the card use?","options":[
                    {"label":"Paper","description":"Light card on the sheet","preview":"draft-a.html"},
                    {"label":"Ink","description":"Dark mark","preview":"draft-b.svg"},
                    {"label":"Neither","description":"Keep the current card"}],"recommended":0}}
            ]}
        ]))?,
    )?;
    host.dispatch(Request::OpenTask {
        task_id: tasks[1].id,
    })?;
    run(&mut host)?;
    approve_fixture_file(&mut host)?;
    let asked = wait(&host, |s| {
        !s.question_options.is_empty() || (!s.running && s.pending.is_none())
    })?;
    ensure!(
        !asked.question_options.is_empty(),
        "Fixture Lead did not ask: {asked:?}"
    );
    drop(host);
    println!("DESKTOP_APP_DATA={}", p.root.keep().display());
    Ok(())
}

/// A retained data directory for looking at the task screens in the real app
/// without a subscription; `scripts/app-check-data.sh` builds it and opens a
/// copy of the app on it. The offline fixture CLI stands in for Codex. One
/// team task finished after Coding and Review calls, with its result card;
/// one waits on the user's answer; one is ready to Run, and its Coding and
/// Review then work for ten minutes. The CLI takes its scripted turns in
/// order, once, so Run works once per directory.
#[test]
#[ignore = "creates a retained, offline-only data directory for checking the real app"]
fn app_check_fixture() -> Result<()> {
    let (p, _) = offline_team_tasks()?;
    fs::write(p.root.path().join("codex/quota-epoch"), "rolling")?;
    println!("DESKTOP_APP_DATA={}", p.root.keep().display());
    Ok(())
}

// The real app preview and the automated restart check use the same offline
// provider, worktrees and recorded tool runs. Only the preview keeps its data.
fn offline_team_tasks() -> Result<(Project, [i64; 3])> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let roles = host.store.roles()?;
    let selected: Vec<_> = ["Lead", "Coding", "Review"]
        .iter()
        .map(|name| {
            roles
                .iter()
                .find(|r| r.definition.name == *name)
                .unwrap()
                .reference
        })
        .collect();
    let mut tasks = Vec::new();
    for title in [
        "Greet people by name",
        "Pick the settings card look",
        "Tidy the settings page",
    ] {
        tasks.push(host.store.create_git_task_with_roles(
            title,
            &p.workspace,
            "main",
            &selected,
            Some(selected[0].id),
        )?);
    }
    // New task keeps the folder it last started a task in; these tasks skip
    // New task, so keep it as it would.
    let mut next = host.settings.clone();
    next.projects = vec![p.workspace.clone()];
    next.new_task_defaults.project = Some(p.workspace.clone());
    host.save_settings(&next)?;
    host.replace_settings(next)?;
    let coding = host
        .store
        .task_crew_revision(tasks[0].id)?
        .config
        .roles
        .iter()
        .find(|r| r.name == "Coding")
        .unwrap()
        .id
        .clone();
    p.mode(FixtureProvider::Codex, "workflow")?;
    let workflow = p.root.path().join("codex/workflow.json");
    let script = |rows: Value| fs::write(&workflow, serde_json::to_vec(&rows)?);
    for task in &tasks {
        host.dispatch(Request::PrepareTask { task_id: task.id })?;
    }

    // Finished: Coding writes, Review reads, and the Lead finishes.
    script(json!([
        {"text":"Coding adds the greeting, then Review checks it.", "calls":[
            {"name":"team_plan","arguments":{"goal":"Greet people by name","items":[
                {"id":"write","text":"Write greet.py","done":false,"running":true,"role_id":coding},
                {"id":"review","text":"Review the change","done":false}]}},
            {"name":"team_call","arguments":{"role":"Coding","instructions":"Write greet.py.","purpose":"work"}}]},
        {"text":"Added greet.py and its test.", "progress":true,
            "write":{"path":"greet.py","content":"def greet(name):\n    return f'Hello, {name.strip()}!'\n"},
            "native_commands":[
                ["/bin/sh","-c","printf '%s\\n' 'import unittest' 'from greet import greet' '' 'class GreetTest(unittest.TestCase):' '    def test_strips_the_name(self):' \"        self.assertEqual(greet(' Ada '), 'Hello, Ada!')\" > test_greet.py"],
                ["/usr/bin/python3","-m","unittest","-v"]],
            "preapproved":true},
        {"text":"Review reads it.", "calls":[{"name":"team_call","arguments":{"role":"Review","instructions":"Read greet.py without editing files.","purpose":"read_only"}}]},
        {"text":"greet.py strips the name before greeting. No problems found."},
        {"text":"greet.py greets people by name, and Review found no problems.", "calls":[{"name":"team_finish","arguments":{}}]}
    ]))?;
    host.dispatch(Request::OpenTask {
        task_id: tasks[0].id,
    })?;
    run(&mut host)?;
    approve_fixture_file(&mut host)?;
    let finished = wait(&host, |s| !s.running)?;
    ensure!(
        tasks[0].workspace.join("greet.py").exists(),
        "Fixture role did not write: {finished:?}"
    );
    // The result card: the passing test run, the changed files on the task's
    // branch, and the PR the Lead opened (observed as gh would report it).
    let checks = host.store.result_checks(tasks[0].id)?;
    ensure!(
        checks
            .tests
            .iter()
            .any(|t| t.label == "unittest" && t.passed == Some(true)),
        "Fixture test run missing: {checks:?}"
    );
    let changes = host.store.workspace_changes(tasks[0].id)?;
    ensure!(
        changes.files.iter().any(|f| f.display_path == "greet.py"),
        "Fixture changes missing: {:?}",
        changes.files
    );
    host.store.record_opened_pull_request(
        tasks[0].id,
        &json!({"url":"https://github.com/example/greet/pull/12","number":12,"state":"OPEN",
            "headRefOid":"a".repeat(40),"baseRefName":"main"})
        .to_string(),
    )?;

    // Waiting on the user: the Lead asks after Coding's draft.
    script(json!([
        {"text":"Coding drafts the card first.", "calls":[{"name":"team_call","arguments":{"role":"Coding","instructions":"Write card.html.","purpose":"work"}}]},
        {"text":"Wrote the draft.", "write":{"path":"card.html","content":"<!doctype html><title>Card</title><body style=\"font:32px system-ui;background:#f3efe6\"><h1>Settings</h1></body>"},"preapproved":true},
        {"text":"The draft is ready.", "calls":[
            {"name":"team_ask","arguments":{"question":"Which look should the settings card use?","options":[
                {"label":"Paper","description":"Light card on the sheet","preview":"card.html"},
                {"label":"Keep it","description":"Leave the current card"}],"recommended":0}}]}
    ]))?;
    host.dispatch(Request::OpenTask {
        task_id: tasks[1].id,
    })?;
    run(&mut host)?;
    approve_fixture_file(&mut host)?;
    let asked = wait(&host, |s| {
        !s.question_options.is_empty() || (!s.running && s.pending.is_none())
    })?;
    ensure!(
        !asked.question_options.is_empty(),
        "Fixture Lead did not ask: {asked:?}"
    );

    // Ready to Run: both roles then work until the user stops them.
    let busy = json!({"text":"Done.", "progress":true,
        "native_commands":[["/bin/sleep","600"]], "preapproved":true, "detach":true});
    script(json!([
        {"text":"Coding and Review work at once.", "calls":[
            {"name":"team_plan","arguments":{"goal":"Tidy the settings page","items":[
                {"id":"tidy","text":"Tidy the layout","done":false,"running":true,"role_id":coding},
                {"id":"read","text":"Read the current page","done":false,"running":true}]}},
            {"name":"team_call","arguments":{"role":"Coding","instructions":"Tidy the settings layout.","purpose":"work"}},
            {"name":"team_call","arguments":{"role":"Review","instructions":"Read the settings page without editing files.","purpose":"read_only"}}]},
        busy.clone(),
        busy,
        {"text":"Both finished.", "calls":[{"name":"team_finish","arguments":{}}]}
    ]))?;
    host.dispatch(Request::OpenTask {
        task_id: tasks[2].id,
    })?;
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    Ok((p, [tasks[0].id, tasks[1].id, tasks[2].id]))
}

#[test]
fn offline_team_journey_survives_restart_and_a_large_history() -> Result<()> {
    let (p, [done, waiting, ready]) = offline_team_tasks()?;
    let mut host = AppHost::open(p.root.path())?;
    let home = host.dispatch(Request::Home { before: None })?;
    assert!(!home["clients"].as_array().unwrap().is_empty());
    let view = host.dispatch(Request::OpenTask { task_id: done })?;
    let tests = view["result_checks"]["tests"].as_array().unwrap();
    let run = tests.iter().find(|t| t["label"] == "unittest").unwrap();
    assert_eq!(run["passed"], true);
    let output = host.dispatch(Request::Reference {
        task_id: done,
        session: view["control"]["session"].as_str().unwrap().into(),
        reference: app_core::timeline::TimelineReference::Tool(run["tool_id"].as_i64().unwrap()),
    })?;
    assert!(output.as_str().unwrap().contains("unittest"));
    let found = host.dispatch(Request::ThreadFind {
        task_id: done,
        query: "greet.py".into(),
        after: None,
    })?;
    assert!(!found["matches"].as_array().unwrap().is_empty());
    // A local edit after the tests must survive paging and relaunch even
    // when Home asks for recaps before the page requests another diff.
    let session = view["control"]["session"].as_str().unwrap().to_owned();
    for sync in [true, false] {
        host.dispatch(Request::GitStatus {
            task_id: done,
            session: session.clone(),
            sync,
        })?;
    }
    let file = host.store.task(done)?.workspace.join("greet.py");
    fs::write(file, "# local edit after tests")?;
    let diff = host.dispatch(Request::Diff {
        task_id: done,
        session,
    })?;
    let checks = host.store.result_checks(done)?;
    assert_eq!(json!(checks.latest_edit_ms), diff["latest_edit_ms"]);
    assert!(checks
        .tests
        .iter()
        .any(|t| t.label == "unittest" && t.outdated));
    let before = host.store.report(waiting)?.attempts.len();
    let question = host.dispatch(Request::OpenTask { task_id: waiting })?;
    assert_eq!(
        question["control"]["question_options"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(question["control"]["running"], false);
    let fresh = host.dispatch(Request::OpenTask { task_id: ready })?;
    assert_eq!(fresh["control"]["can_run"], true);
    assert_eq!(fresh["control"]["running"], false);
    host.dispatch(Request::ArchiveTask {
        task_id: done,
        archived: true,
    })?;
    assert!(host.dispatch(Request::OpenTask { task_id: done }).is_err());

    // Move all three past the first page. Paging must not lose a task or
    // wake the unanswered Lead, including after reopening the data store.
    // Only the three original tasks need Git. Paging rows need no Git
    // status checks or copies of the original project's workspace baseline.
    let history = p.root.path().join("history");
    fs::create_dir(&history)?;
    for index in 0..105 {
        host.store
            .create_task(&format!("History {index}"), &history)?;
    }
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut host = AppHost::open(p.root.path())?;
    let mut page = host.dispatch(Request::Home { before: None })?;
    let mut seen = std::collections::BTreeSet::new();
    loop {
        for row in page["tasks"].as_array().unwrap() {
            assert!(seen.insert(row["id"].as_i64().unwrap()));
        }
        let Some(before) = page["next_before"].as_i64() else {
            break;
        };
        page = host.dispatch(Request::OlderTasks { before })?;
    }
    assert!(seen.len() >= 107 && seen.contains(&waiting) && seen.contains(&ready));
    assert!(!seen.contains(&done));
    let recaps = host.dispatch(Request::TaskRecaps {
        task_ids: vec![done],
    })?;
    assert_eq!(recaps[0]["checks"], json!(checks));
    host.dispatch(Request::ArchiveTask {
        task_id: done,
        archived: false,
    })?;
    let reopened = host.dispatch(Request::OpenTask { task_id: done })?;
    assert_eq!(reopened["result_checks"], json!(checks));
    let resumed = host.dispatch(Request::OpenTask { task_id: waiting })?;
    assert_eq!(
        resumed["control"]["question_options"],
        question["control"]["question_options"]
    );
    assert_eq!(host.store.report(waiting)?.attempts.len(), before);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn a_lead_that_stops_a_loop_says_how_many_rounds() -> Result<()> {
    let (p, mut host) = fixture()?;
    let options = json!([
        {"label":"Keep it","description":"Throttled as it is"},
        {"label":"Ask Architecture","description":"Rethink where events come from"}]);
    p.mode(FixtureProvider::Codex, "workflow")?;
    fs::write(
        p.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!([
            {"text":"Review and Coding keep going back and forth.", "calls":[{"name":"team_ask",
                "arguments":{"question":"Which way?","options":options,"loop_rounds":3}}]},
            {"text":"Next question.", "calls":[{"name":"team_ask",
                "arguments":{"question":"Ship it?","options":options}}]}
        ]))?,
    )?;
    run(&mut host)?;
    let asked = wait(&host, |s| {
        !s.question_options.is_empty() || !s.running && s.pending.is_none()
    })?;
    assert!(
        asked
            .question
            .as_deref()
            .is_some_and(|q| q.contains("Which way?")),
        "{asked:?}"
    );
    assert_eq!(asked.question_loop_rounds, Some(3));
    apply(
        &mut host,
        Action::Answer {
            session: asked.session,
            revision: asked.revision,
            workflow_revision: asked.workflow_revision,
            answer: "Keep it".into(),
        },
    )?;
    // A later question that stops no loop says nothing about rounds.
    let next = wait(&host, |s| {
        s.question
            .as_deref()
            .is_some_and(|q| q.contains("Ship it?"))
            || !s.running && s.pending.is_none() && s.question.is_none()
    })?;
    assert!(
        next.question
            .as_deref()
            .is_some_and(|q| q.contains("Ship it?")),
        "{next:?}"
    );
    assert_eq!(next.question_loop_rounds, None);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn trash_detaches_controllers_and_restore_does_not_execute() -> Result<()> {
    let (p, mut host) = fixture()?;
    let old = snapshot(&host)?;
    let home = host.dispatch(Request::TrashTask { task_id: p.task.id })?;
    assert!(home["tasks"].as_array().unwrap().is_empty());
    assert!(host
        .dispatch(Request::OpenTask { task_id: p.task.id })
        .is_err());
    assert!(host
        .dispatch(Request::Poll {
            task_id: p.task.id,
            session: old.session,
            since_revision: None,
            report_revision: None,
        })
        .is_err());
    let trash = host.dispatch(Request::Trash { before: None })?;
    assert_eq!(trash["tasks"][0]["task"]["id"], p.task.id);
    host.dispatch(Request::RestoreTask { task_id: p.task.id })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert!(!snapshot(&host)?.running);
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    Ok(())
}

#[test]
fn archive_and_trash_rows_name_the_folder_like_home() -> Result<()> {
    let (p, mut host) = fixture()?;
    let home = host.home(None)?;
    let row = home["tasks"][0].clone();
    assert_eq!(row["id"], p.task.id);
    let before = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
    )?;
    let moved = host.dispatch(Request::ArchiveTask {
        task_id: p.task.id,
        archived: true,
    })?;
    assert_eq!(moved, json!({ "archived": true }));
    let archive = host.dispatch(Request::Archive {})?;
    // The row's line shows the day the task was archived.
    let at = archive["archived_ms"][p.task.id.to_string()]
        .as_i64()
        .expect("the archive time is recorded");
    assert!(at >= before, "{at} < {before}");
    let archived = &archive["tasks"][0];
    // The same row Home showed: folder, status, PRs and last activity.
    for key in [
        "id",
        "project",
        "no_folder",
        "status",
        "pull_requests",
        "title",
    ] {
        assert_eq!(archived[key], row[key], "{key}");
    }
    assert!(archived["last_activity_ms"].as_i64().is_some());
    // Restoring forgets the time; archiving again records a new one.
    host.dispatch(Request::ArchiveTask {
        task_id: p.task.id,
        archived: false,
    })?;
    assert_eq!(host.store.archived_times()?.len(), 0);
    host.dispatch(Request::ArchiveTask {
        task_id: p.task.id,
        archived: true,
    })?;
    assert!(host.store.archived_times()?[&p.task.id] >= at);
    host.dispatch(Request::TrashTask { task_id: p.task.id })?;
    assert_eq!(host.dispatch(Request::Archive {})?["tasks"], json!([]));
    assert_eq!(
        host.dispatch(Request::Archive {})?["archived_ms"],
        json!({})
    );
    let trash = host.dispatch(Request::Trash { before: None })?;
    assert_eq!(trash["tasks"][0]["project"], row["project"]);
    assert_eq!(trash["tasks"][0]["no_folder"], false);
    Ok(())
}

#[test]
fn trash_only_offers_another_page_when_it_has_more_tasks() -> Result<()> {
    let (p, mut host) = fixture()?;
    let mut ids = Vec::new();
    for _ in 0..50 {
        let task = host.store.create_task("old", &p.workspace)?;
        ids.push(task.id);
        host.store.trash_task(task.id)?;
    }
    let full = host.dispatch(Request::Trash { before: None })?;
    assert_eq!(full["tasks"].as_array().unwrap().len(), 50);
    assert_eq!(full["next_before"], Value::Null);
    let newest = host.store.create_task("new", &p.workspace)?;
    host.store.trash_task(newest.id)?;
    let first = host.dispatch(Request::Trash { before: None })?;
    assert_eq!(first["next_before"]["task_id"], ids[1]);
    let last = host.dispatch(Request::Trash {
        before: Some(serde_json::from_value(first["next_before"].clone())?),
    })?;
    assert_eq!(last["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(last["tasks"][0]["task"]["id"], ids[0]);
    assert_eq!(last["next_before"], Value::Null);
    Ok(())
}

#[test]
fn deleting_from_trash_is_permanent() -> Result<()> {
    let (p, mut host) = fixture()?;
    assert!(host
        .dispatch(Request::DeleteTrashed {
            task_id: Some(p.task.id)
        })
        .is_err());
    host.dispatch(Request::TrashTask { task_id: p.task.id })?;
    let trash = host.dispatch(Request::DeleteTrashed {
        task_id: Some(p.task.id),
    })?;
    // The maintenance pass may already have removed it.
    assert!(trash["tasks"].as_array().unwrap().len() <= 1);
    assert!(host
        .dispatch(Request::RestoreTask { task_id: p.task.id })
        .is_err());
    host.dispatch(Request::DeleteTrashed { task_id: None })?;
    Ok(())
}

#[test]
fn trash_cancels_a_pending_approval_before_hiding_the_task() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "open('must-not-run','w').close()")?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    host.dispatch(Request::TrashTask { task_id: p.task.id })?;
    assert!(!host.runtime.has_active_work());
    assert!(!p.workspace.join("must-not-run").exists());
    host.dispatch(Request::RestoreTask { task_id: p.task.id })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert!(!snapshot(&host)?.running);
    assert!(respond(&mut host, &pending).is_err());
    Ok(())
}

#[test]
fn trash_refused_by_another_running_task_leaves_the_task_open() -> Result<()> {
    let (p, mut host) = fixture()?;
    let crew = host.store.default_crew()?.reference.id;
    let idle = host
        .store
        .create_task_with_saved_crew("idle", &p.workspace, Some(crew))?;
    host.dispatch(Request::PrepareTask { task_id: idle.id })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    command(&p, &host, "open('must-not-run','w').close()")?;
    run(&mut host)?;
    wait(&host, |s| s.pending.is_some())?;
    let error = host
        .dispatch(Request::TrashTask { task_id: idle.id })
        .unwrap_err();
    assert!(error.to_string().starts_with("Another task is running"));
    assert!(host.views.iter().any(|(id, _)| *id == idle.id));
    assert!(host.store.trashed_tasks(None, 50)?.is_empty());
    Ok(())
}

#[test]
fn failed_trash_can_reopen_without_losing_cancellation_or_replaying_approval() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "open('must-not-run','w').close()")?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER reject_cancel BEFORE INSERT ON events WHEN NEW.kind='stop_requested' BEGIN SELECT RAISE(FAIL,'injected'); END;")?;
    assert!(host
        .dispatch(Request::TrashTask { task_id: p.task.id })
        .is_err());
    assert!(!snapshot(&host)?.running);
    assert!(host.runtime.has_active_work());
    assert!(host.store.trashed_tasks(None, 50)?.is_empty());
    let client = host.settings.runtime.clients[0].clone();
    assert!(host
        .connect(client, Some(&p.workspace), 90.0, &BTreeMap::new())
        .is_err());
    assert!(host
        .dispatch(Request::OpenTask { task_id: p.task.id })
        .is_err());
    db.execute_batch("DROP TRIGGER reject_cancel;")?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    // The joined worker could not finish the attempt: the cancellation is
    // saved, and recovery settles the owned process before trashing.
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Stopping);
    let s = snapshot(&host)?;
    assert!(!s.running);
    assert!(!host.runtime.has_active_work());
    assert!(respond(&mut host, &pending).is_err());
    assert!(!p.workspace.join("must-not-run").exists());
    let owner = s.recovery.context("recovery owner")?;
    apply(
        &mut host,
        Action::Recover {
            session: s.session,
            revision: s.revision,
            workflow_revision: s.workflow_revision,
            owner,
        },
    )?;
    // Nothing the run started is left in the workspace, so the stop is
    // confirmed without asking again.
    let s = wait(&host, |s| !s.running && s.recovery.is_none())?;
    assert!(s.pending.is_none());
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
    host.dispatch(Request::TrashTask { task_id: p.task.id })?;
    host.dispatch(Request::RestoreTask { task_id: p.task.id })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
    assert!(!snapshot(&host)?.running);
    Ok(())
}

#[test]
fn workspace_files_list_only_git_repositories() -> Result<()> {
    let (p, mut host) = fixture()?;
    // The fixture's plain folder is not a repository, and a relative path is refused.
    assert!(host
        .dispatch(Request::WorkspaceFiles {
            draft: None,
            path: p.workspace,
            query: String::new()
        })
        .is_err());
    assert!(host
        .dispatch(Request::WorkspaceFiles {
            draft: None,
            query: String::new(),
            path: "relative".into(),
        })
        .is_err());
    let repository = tempfile::tempdir()?;
    let status = std::process::Command::new("/usr/bin/git")
        .arg("-C")
        .arg(repository.path())
        .args(["init", "-q"])
        .status()?;
    assert!(status.success());
    std::fs::create_dir(repository.path().join("docs"))?;
    std::fs::write(repository.path().join("docs/notes.md"), "notes")?;
    let listed = host.dispatch(Request::WorkspaceFiles {
        draft: None,
        query: String::new(),
        path: repository.path().to_path_buf(),
    })?;
    assert_eq!(
        listed,
        json!({
            "entries": [
                { "path": "docs", "folder": true },
                { "path": "docs/notes.md", "folder": false },
            ],
            "truncated": false,
        })
    );
    Ok(())
}

#[test]
fn limits_and_source_summary_are_saved_without_reconnecting() -> Result<()> {
    let (p, mut host) = fixture()?;
    // A plain folder needs Git setup before a task can start.
    let info = host.dispatch(Request::ProjectInfo {
        project: p.workspace.clone(),
    })?;
    assert!(info["git"].is_null());
    let created = host.dispatch(Request::SetUpGit {
        project: p.workspace.clone(),
        token: info["setup"]["token"].as_str().unwrap().into(),
    })?;
    assert_eq!(created, json!({"created": true}));
    let current = host.dispatch(Request::ProjectInfo {
        project: p.workspace.clone(),
    })?;
    assert!(current["git"].is_object());
    assert!(current["setup"].is_null());
    let crew = host.store.default_crew()?.reference;
    create_selected_task(
        &mut host,
        Some(p.workspace.clone()),
        "HEAD".into(),
        CrewSelection::Saved { crew },
        "Remember the location".into(),
    )?;
    approve_fixture_file(&mut host)?;
    wait(&host, |s| !s.running)?;

    let windows: Vec<String> = host.settings.runtime.policy.models[0]
        .limits
        .iter()
        .map(|l| l.window.clone())
        .collect();
    assert!(!windows.is_empty());
    let revision = host.settings.runtime.policy.revision.clone();
    let limits: BTreeMap<String, f64> = windows.iter().map(|w| (w.clone(), 55.0)).collect();
    let home = host.dispatch(Request::SetLimits {
        account: None,
        provider: Provider::Codex,
        limits,
    })?;
    assert_ne!(home["policy"]["revision"], revision.as_str());
    assert!(host.settings.runtime.policy.models[0]
        .limits
        .iter()
        .all(|l| l.max_percent == 55.0));
    assert!(host
        .dispatch(Request::SetLimits {
            account: None,
            provider: Provider::Codex,
            limits: BTreeMap::from([("unreported".into(), 50.0)]),
        })
        .is_err());
    assert!(host
        .dispatch(Request::SetLimits {
            account: None,
            provider: Provider::Codex,
            limits: windows.iter().map(|w| (w.clone(), 0.0)).collect(),
        })
        .is_err());

    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut reopened = AppHost::open(p.root.path())?;
    assert!(reopened.settings.runtime.policy.models[0]
        .limits
        .iter()
        .all(|l| l.max_percent == 55.0));
    // Connection checks need no project; discovery uses an empty app folder.
    let client = reopened.settings.runtime.clients[0].clone();
    reopened.dispatch(Request::Connect {
        client,
        workspace: None,
        max_percent: 80.0,
        limits: BTreeMap::new(),
    })?;
    assert!(p.root.path().join("discovery").is_dir());
    Ok(())
}

#[test]
fn closed_host_releases_claim_inherited_by_an_unrelated_child() -> Result<()> {
    let output = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "host::tests::host_claim_inheritance_fixture",
            "--ignored",
            "--nocapture",
        ])
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
#[ignore = "isolated fork fixture for desktop claim lifetime"]
fn host_claim_inheritance_fixture() -> Result<()> {
    use std::os::unix::net::UnixStream;
    struct ChildGuard {
        pid: i32,
        gate: UnixStream,
    }
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.gate.write_all(&[1]);
            // SAFETY: pid is the owned child; null discards its exit status.
            unsafe { libc::waitpid(self.pid, std::ptr::null_mut(), 0) };
        }
    }
    let root = tempfile::tempdir()?;
    let host = AppHost::open(root.path())?;
    assert!(AppHost::open(root.path()).is_err());
    let (parent, child) = UnixStream::pair()?;
    // SAFETY: the child only calls async-signal-safe functions before _exit.
    let pid = unsafe { libc::fork() };
    ensure!(pid >= 0, "fork failed");
    if pid == 0 {
        // SAFETY: descriptors are inherited, byte is writable, and _exit skips destructors.
        unsafe {
            libc::close(parent.as_raw_fd());
            let mut byte = 0u8;
            libc::read(child.as_raw_fd(), (&mut byte as *mut u8).cast(), 1);
            libc::_exit(0);
        }
    }
    let _child = ChildGuard { pid, gate: parent };
    drop(child);
    drop(host);
    let reopened = AppHost::open(root.path())?;
    drop(reopened);
    Ok(())
}

#[test]
fn native_host_answers_limit_questions_through_text_and_structured_requests() -> Result<()> {
    for (structured, answer) in [
        (false, "기다리기"),
        (false, "멈추기"),
        (true, "기다리기"),
        (true, "멈추기"),
    ] {
        let (p, mut host) = fixture()?;
        p.mode(FixtureProvider::Codex, "quota-high")?;
        run(&mut host)?;
        let question = wait(&host, |s| s.waiting_until.is_some())?;
        assert!(!question.can_run);
        assert!(question.question.is_none());
        let page = host.store.timeline(p.task.id, None, 200)?;
        let body = page
            .entries
            .iter()
            .map(|e| format!("{} {}", e.text, e.detail))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(question.limit_question.is_none());
        let details = host.store.limit_question(p.task.id)?.unwrap();
        // The wait names the limit it waits on, model and window.
        let waiting = question
            .waiting_limit
            .as_ref()
            .expect("a waiting task names its limit");
        assert_eq!(
            (&waiting.model, &waiting.window),
            (&details.model, &details.window)
        );
        assert!(!body.contains(&details.model.account));
        for forbidden in ["모델 1:", "모델 번호", "답변:", " / effort "] {
            assert!(!body.contains(forbidden), "{body}");
        }
        assert!(body.contains(&details.text()), "{body}");
        assert!(!body.contains(details.window.as_deref().unwrap()), "{body}");
        assert!(details.resets_ms > 0);
        assert_eq!(details.model, host.settings.runtime.catalog[0].model);
        let request: Request = if structured {
            let choice = if answer == "기다리기" {
                LimitChoice::Wait
            } else {
                LimitChoice::Stop
            };
            for (session, revision, workflow_revision) in [
                (
                    "old-controller".to_owned(),
                    question.revision,
                    question.workflow_revision,
                ),
                (
                    question.session.clone(),
                    question.revision + 1,
                    question.workflow_revision,
                ),
                (
                    question.session.clone(),
                    question.revision,
                    question.workflow_revision + 1,
                ),
            ] {
                assert!(host
                    .dispatch(Request::Action {
                        task_id: p.task.id,
                        action: Action::AnswerLimit {
                            session,
                            revision,
                            workflow_revision,
                            choice: choice.clone(),
                            same_cause: false,
                        },
                    })
                    .is_err());
            }
            serde_json::from_value(json!({
                "op":"action", "task_id":p.task.id,
                "action":{"action":"answer_limit","session":question.session,"revision":question.revision,
                    "workflow_revision":question.workflow_revision,"choice":choice}
            }))?
        } else {
            serde_json::from_value(json!({
                "op":"action", "task_id":p.task.id,
                "action":{"action":"message","session":question.session,"message_id":"limit-answer","text":answer,"reply_to":question.workflow_revision}
            }))?
        };
        host.dispatch(request)?;
        if answer == "기다리기" {
            // The task was already waiting; the answer wakes it and it waits again.
            let waiting = wait(&host, |s| {
                s.waiting_until.is_some() && s.pending_messages == 0
            })?;
            host.dispatch(Request::OpenTask { task_id: p.task.id })?;
            let reopened = wait(&host, |s| s.waiting_until.is_some())?;
            assert_eq!(reopened.workflow_revision, waiting.workflow_revision);
            assert_eq!(reopened.waiting_until, waiting.waiting_until);
            assert!(reopened.running);
            if structured {
                apply(
                    &mut host,
                    Action::AnswerLimit {
                        session: reopened.session,
                        revision: reopened.revision,
                        workflow_revision: reopened.workflow_revision,
                        choice: LimitChoice::Stop,
                        same_cause: false,
                    },
                )?;
                wait(&host, |s| !s.running)?;
                assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
            }
        } else {
            assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
        }
        host.dispatch(Request::Shutdown {})?;
        drop(host);
        let mut reopened = AppHost::open(p.root.path())?;
        reopened.dispatch(Request::OpenTask { task_id: p.task.id })?;
        let restored = snapshot(&reopened)?;
        assert!(!restored.running);
        assert!(restored.waiting_until.is_none());
        assert!(reopened.store.report(p.task.id)?.attempts.is_empty());
        if answer == "기다리기" && !structured {
            assert!(restored.limit_question.is_some());
        }
        reopened.dispatch(Request::Shutdown {})?;
    }
    Ok(())
}

#[test]
fn a_limit_offers_connected_models_without_reading_other_accounts_before_the_run() -> Result<()> {
    let (p, mut host) = fixture()?;
    let other = p.fixture(FixtureProvider::Claude)?;
    host.dispatch(Request::Connect {
        client: other.configured(),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.0,
        limits: BTreeMap::new(),
    })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    // From here on, every launch of the Claude CLI leaves a line.
    let claude = other.executable.parent().unwrap();
    fs::write(claude.join("trace-metadata"), "")?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    wait(&host, |s| s.waiting_until.is_some())?;
    let question = host.store.limit_question(p.task.id)?.unwrap();
    assert!(
        question
            .models
            .iter()
            .any(|m| m.model.provider == "anthropic"),
        "{:?}",
        question.models
    );
    assert!(
        !claude.join("processes").exists(),
        "a Codex run read Claude's metadata"
    );
    Ok(())
}

#[test]
fn connecting_a_model_refreshes_the_pending_limit_question_without_execution() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    let original = wait(&host, |s| s.waiting_until.is_some())?;
    assert!(host
        .store
        .limit_question(p.task.id)?
        .unwrap()
        .models
        .is_empty());
    let other = p.fixture(FixtureProvider::Claude)?;
    host.dispatch(Request::Connect {
        client: other.configured(),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.0,
        limits: BTreeMap::new(),
    })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    let refreshed = snapshot(&host)?;
    let choices = host.store.limit_question(p.task.id)?.unwrap();
    assert!(!choices.models.is_empty());
    assert_ne!(original.workflow_revision, refreshed.workflow_revision);
    assert!(!refreshed.running);
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    assert!(host
        .store
        .send_message_at(
            p.task.id,
            "stale-choice",
            "모델 1",
            Some(original.workflow_revision)
        )
        .is_err());
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert_eq!(
        snapshot(&host)?.workflow_revision,
        refreshed.workflow_revision
    );
    assert!(host.store.send_message_at(
        p.task.id,
        "new-choice",
        "모델 1",
        Some(refreshed.workflow_revision)
    )?);
    assert_eq!(
        host.store.task_model_changes(p.task.id)?[0].model,
        choices.models[0].model
    );
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    Ok(())
}

#[test]
fn a_new_limit_question_rejects_only_unreceived_unbound_messages() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    let initial = snapshot(&host)?;
    assert!(initial.question.is_none());
    let unbound = |id: &str| Action::Message {
        session: initial.session.clone(),
        message_id: id.into(),
        text: "멈추기".into(),
        reply_to: None,
        to_attempt: None,
        queue: false,
    };
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER fail_message_receipt BEFORE INSERT ON user_messages BEGIN SELECT RAISE(ABORT,'receipt unavailable'); END;")?;
    assert!(!apply(&mut host, unbound("unreceived"))
        .unwrap_err()
        .is::<StaleMessageQuestion>());
    assert!(host.store.user_messages(p.task.id, 0, 100)?.is_empty());
    db.execute_batch("DROP TRIGGER fail_message_receipt;")?;
    // A different message was committed while the view still had no question.
    host.store
        .send_message_at(p.task.id, "saved", "멈추기", None)?;
    run(&mut host)?;
    let question = wait(&host, |s| s.waiting_until.is_some())?;
    apply(&mut host, unbound("saved"))?;
    assert!(snapshot(&host)?.limit_question.is_none());
    assert!(host.store.limit_question(p.task.id)?.is_some());
    assert!(apply(&mut host, unbound("unreceived"))
        .unwrap_err()
        .is::<StaleMessageQuestion>());
    assert_eq!(host.store.user_messages(p.task.id, 0, 100)?.len(), 1);
    apply(
        &mut host,
        Action::Message {
            session: question.session,
            message_id: "current-question-answer".into(),
            text: "멈추기".into(),
            reply_to: Some(question.workflow_revision),
            to_attempt: None,
            queue: false,
        },
    )?;
    assert_eq!(host.store.user_messages(p.task.id, 0, 100)?.len(), 2);
    assert!(snapshot(&host)?.question.is_none());
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn a_refused_connection_keeps_the_limit_wait() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    wait(&host, |s| s.waiting_until.is_some())?;
    let begin =
        |max_percent, account: Option<&str>, workspace: Option<PathBuf>| Request::BeginConnection {
            provider: Provider::Codex,
            account: account.map(Into::into),
            executable: None,
            workspace,
            max_percent,
            limits: BTreeMap::new(),
        };
    for request in [
        begin(0.0, None, None),
        begin(90.0, Some("unknown account"), None),
        begin(90.0, None, Some(p.workspace.join("missing"))),
    ] {
        assert!(host.dispatch(request).is_err());
        assert!(snapshot(&host)?.waiting_until.is_some());
    }
    Ok(())
}

#[test]
fn handled_limit_reply_does_not_leave_a_completed_task_cancellable() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    wait(&host, |s| s.waiting_until.is_some())?;
    response(&p, &host, flow::Action::Complete)?;
    // Pause the automatic wait as closing the app does, then let the reset
    // pass; dispatch must still use fresh admission.
    host.runtime.end_limit_waits()?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    let question = snapshot(&host)?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute(
        "UPDATE task_limits SET data=json_set(data,'$.resets_ms',0) WHERE task_id=?1",
        [p.task.id],
    )?;
    let ceilings = host
        .settings
        .runtime
        .policy
        .models
        .iter()
        .flat_map(|m| &m.limits)
        .map(|l| (l.window.clone(), 100.0))
        .collect();
    host.set_limits(Provider::Codex, None, &ceilings)?;
    apply(
        &mut host,
        Action::Message {
            session: question.session,
            message_id: "wait".into(),
            text: "기다리기".into(),
            reply_to: Some(question.workflow_revision),
            to_attempt: None,
            queue: false,
        },
    )?;
    let completed = wait(&host, |s| !s.running)?;
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Completed);
    assert_eq!(host.store.outstanding_messages(p.task.id)?, 0);
    assert!(!completed.can_cancel);
    assert!(apply(
        &mut host,
        Action::Cancel {
            session: completed.session,
            revision: completed.revision,
            workflow_revision: Some(completed.workflow_revision),
            owner: completed.recovery,
        }
    )
    .is_err());
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Completed);
    assert_eq!(
        host.store.user_messages(p.task.id, 0, 100)?[0].status,
        "applied"
    );
    Ok(())
}

fn configured_host_lead(host: &mut AppHost) -> Result<RoleRevision> {
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = lead.definition;
    definition.model = Some(host.settings.runtime.catalog[0].model.clone());
    definition.effort = Some(Effort::Level("low".into()));
    host.store
        .update_role(lead.reference, definition, &host.settings.runtime.catalog)
}
fn host_lead_binding(role: RoleRef) -> RoleBinding {
    RoleBinding {
        role,
        required: true,
    }
}

fn create_host_role(host: &mut AppHost, name: &str) -> Result<RoleRevision> {
    let definition = RoleDefinition {
        description: None,
        requires_computer_use: false,
        fresh_session: false,

        speed: Default::default(),
        symbol: RoleSymbol::Sparkles,
        effort: Some(Effort::Level("low".into())),
        model: Some(host.settings.runtime.catalog[0].model.clone()),
        name: name.into(),
        instructions: "Handle the fixture request".into(),
        functions: vec![],
    };
    Ok(serde_json::from_value(
        host.dispatch(Request::CreateRole { definition })?,
    )?)
}

#[test]
fn role_and_team_requests_preserve_models_revisions_and_task_history() -> Result<()> {
    let (p, mut host) = fixture()?;
    let role = create_host_role(&mut host, "Inspect")?;
    let lead = configured_host_lead(&mut host)?;
    let listed = host.dispatch(Request::Home { before: None })?;
    assert!(host
        .store
        .roles()?
        .iter()
        .any(|r| r.reference == role.reference));
    assert!(!listed["catalog"].as_array().unwrap().is_empty());
    let crew: CrewRevision =
        serde_json::from_value(host.dispatch(Request::CreateCrewFromRoles {
            name: "Read only".into(),
            bindings: vec![
                RoleBinding {
                    role: role.reference,
                    required: true,
                },
                host_lead_binding(lead.reference),
            ],
            planner: None,
        })?)?;
    let task =
        host.store
            .create_task_with_saved_crew("Pinned", &p.workspace, Some(crew.reference.id))?;
    let mut definition = role.definition.clone();
    definition.instructions = "Read without modifying files".into();
    let updated: RoleRevision = serde_json::from_value(host.dispatch(Request::UpdateRole {
        expected: role.reference,
        definition: definition.clone(),
    })?)?;
    assert!(host
        .dispatch(Request::UpdateRole {
            expected: role.reference,
            definition
        })
        .is_err());
    let crews: Vec<CrewRevision> =
        serde_json::from_value(host.dispatch(Request::Home { before: None })?["teams"].clone())?;
    let latest = crews
        .iter()
        .find(|t| t.reference.id == crew.reference.id)
        .unwrap();
    assert_eq!(latest.config.roles[0].definition, Some(updated.reference));
    assert_eq!(
        host.store.task_crew_revision(task.id)?,
        host.store.crew_revision(crew.reference)?
    );
    assert!(host.store.report(task.id)?.attempts.is_empty());
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    let mut changed = updated.definition.clone();
    changed.effort = Some("high".into());
    let changed =
        host.store
            .update_role(updated.reference, changed, &host.settings.runtime.catalog)?;
    let restored = host.store.update_role(
        changed.reference,
        updated.definition.clone(),
        &host.settings.runtime.catalog,
    )?;
    assert_eq!(restored.definition, updated.definition);
    assert!(host
        .dispatch(Request::TaskExecution {
            task_id: task.id,
            session: "wrong".into()
        })
        .is_err());
    host.dispatch(Request::PrepareTask { task_id: task.id })?;
    let session = snapshot(&host)?.session;
    let pinned = host.dispatch(Request::TaskExecution {
        task_id: task.id,
        session,
    })?;
    assert_eq!(pinned["reference"], json!(crew.reference));
    assert_eq!(
        host.store.task_crew_revision(task.id)?,
        host.store.crew_revision(crew.reference)?
    );
    // A role may start unconfigured, like the default roles before a
    // subscription; it cannot run until a model is chosen.
    let mut unset = updated.definition;
    unset.model = None;
    unset.effort = None;
    let created = host.dispatch(Request::CreateRole { definition: unset })?;
    assert!(created["definition"]["model"].is_null());
    assert!(created["definition"]["effort"].is_null());
    Ok(())
}

#[test]
fn selected_roles_and_teams_are_pinned_in_plain_and_git_workspaces() -> Result<()> {
    let workspace_cases = [false, true].into_iter().flat_map(|git| {
        ["role", "team", "ad_hoc"]
            .into_iter()
            .map(move |kind| (git, kind))
    });
    for (git, kind) in workspace_cases {
        let (p, mut host) = fixture()?;
        if git {
            fs::write(p.workspace.join("tracked.txt"), "initial\n")?;
            for args in [
                vec!["init", "--quiet"],
                vec!["add", "tracked.txt"],
                vec![
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--quiet",
                    "-m",
                    "initial",
                ],
            ] {
                let output = std::process::Command::new("/usr/bin/git")
                    .current_dir(&p.workspace)
                    .args(args)
                    .output()?;
                ensure!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
        let first = if kind == "role" {
            let crew = host.store.default_crew()?;
            let lead = crew
                .config
                .roles
                .iter()
                .find(|r| Some(r.id.as_str()) == crew.config.orchestrator.as_deref())
                .unwrap()
                .definition
                .unwrap();
            let mut definition = host.store.role_revision(lead)?.definition;
            definition.model = Some(host.settings.runtime.catalog[0].model.clone());
            definition.effort = Some(Effort::Level("low".into()));
            host.store
                .update_role(lead, definition, &host.settings.runtime.catalog)?
        } else {
            configured_host_lead(&mut host)?
        };
        let mut roles = vec![first.reference];
        if kind == "ad_hoc" {
            roles.push(create_host_role(&mut host, "Explore")?.reference);
        }
        let crew = match kind {
            "team" => CrewSelection::Saved {
                crew: host
                    .store
                    .create_crew_from_roles(
                        "Saved crew".into(),
                        &[RoleBinding {
                            role: first.reference,
                            required: false,
                        }],
                        Some(first.reference.id),
                    )?
                    .reference,
            },
            "role" => CrewSelection::Role {
                role: first.reference,
            },
            _ => CrewSelection::AdHoc {
                roles: roles.clone(),
                planner: Some(first.reference.id),
            },
        };
        let count = host.store.crews()?.len();
        p.mode(FixtureProvider::Codex, "quota-high")?;
        let result = if git {
            create_selected_task(
                &mut host,
                Some(p.workspace.clone()),
                "HEAD".into(),
                crew,
                "Inspect this folder".into(),
            )?
        } else {
            // A legacy current-folder task can still run, but NewTask never creates one.
            let task =
                host.store
                    .create_task_with_crew("Inspect this folder", &p.workspace, &crew)?;
            host.activate_created(task, None, Some(&p.workspace))?
        };
        assert!(result["run_error"].is_null());
        let id = result["task_id"].as_i64().unwrap();
        let question = wait(&host, |s| s.waiting_until.is_some())?;
        let selected = host.store.task_crew_revision(id)?;
        assert_eq!(
            selected.config.composition,
            if kind == "team" {
                CompositionKind::Saved
            } else {
                CompositionKind::AdHoc
            }
        );
        assert_eq!(selected.config.roles.len(), roles.len());
        assert_eq!(selected.config.roles[0].definition, Some(first.reference));
        assert_eq!(host.store.crews()?.len(), count);
        assert_eq!(host.store.git_workspace(id)?.is_some(), git);
        assert!(host.store.report(id)?.attempts.is_empty());
        apply(
            &mut host,
            Action::AnswerLimit {
                session: question.session,
                revision: question.revision,
                workflow_revision: question.workflow_revision,
                choice: LimitChoice::Stop,
                same_cause: false,
            },
        )?;
        assert_eq!(host.store.task(id)?.state, TaskState::Interrupted);
        host.dispatch(Request::Shutdown {})?;
    }
    Ok(())
}

#[test]
fn structured_limit_switch_uses_current_choices_and_preserves_starting_team() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    let original = wait(&host, |s| s.waiting_until.is_some())?;
    let pinned = host.store.task_crew_revision(p.task.id)?;
    let other = p.fixture(FixtureProvider::Claude)?;
    host.dispatch(Request::Connect {
        client: other.configured(),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    let current = snapshot(&host)?;
    let model = current.limit_question.as_ref().unwrap().models[0]
        .model
        .clone();
    assert!(apply(
        &mut host,
        Action::AnswerLimit {
            session: current.session.clone(),
            revision: current.revision,
            workflow_revision: original.workflow_revision,
            choice: LimitChoice::Switch {
                effort: None,
                model: model.clone()
            },
            same_cause: false,
        }
    )
    .is_err());
    let mut unknown = model.clone();
    unknown.model = "not-in-question".into();
    assert!(apply(
        &mut host,
        Action::AnswerLimit {
            session: current.session.clone(),
            revision: current.revision,
            workflow_revision: current.workflow_revision,
            choice: LimitChoice::Switch {
                effort: None,
                model: unknown
            },
            same_cause: false,
        }
    )
    .is_err());
    apply(
        &mut host,
        Action::AnswerLimit {
            session: current.session.clone(),
            revision: current.revision,
            workflow_revision: current.workflow_revision,
            choice: LimitChoice::Wait,
            same_cause: false,
        },
    )?;
    let current = wait(&host, |s| s.waiting_until.is_some())?;
    apply(
        &mut host,
        Action::AnswerLimit {
            session: current.session,
            revision: current.revision,
            workflow_revision: current.workflow_revision,
            choice: LimitChoice::Switch {
                effort: None,
                model: model.clone(),
            },
            same_cause: false,
        },
    )?;
    let resumed = wait(&host, |s| s.pending.is_some() || !s.running)?;
    if resumed.running {
        assert_eq!(resumed.pending.as_ref().unwrap().kind, "claude_approval");
        assert!(!p.workspace.join("result.txt").exists());
        apply(
            &mut host,
            Action::Cancel {
                session: resumed.session,
                revision: resumed.revision,
                workflow_revision: Some(resumed.workflow_revision),
                owner: resumed.recovery,
            },
        )?;
        wait(&host, |s| !s.running)?;
    }
    assert_eq!(host.store.task_model_changes(p.task.id)?[0].model, model);
    assert_eq!(host.store.crew_revision(pinned.reference)?, pinned);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn planned_role_calls_show_while_the_task_works() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "open('result.txt','w').write('x')")?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    assert!(pending.planned_roles.is_empty());
    let crew = host.store.task_crew_revision(p.task.id)?;
    let lead = crew.config.orchestrator.clone();
    let role = crew
        .config
        .roles
        .iter()
        .find(|r| Some(&r.id) != lead.as_ref())
        .unwrap()
        .clone();
    // Only steps the Lead gave a role and has not started or finished are planned.
    let plan: app_core::TaskPlan = serde_json::from_value(json!({
        "goal": "Ship",
        "items": [
            {"id": "a", "text": "Check the core", "done": true, "role_id": role.id},
            {"id": "b", "text": "Build the screen", "done": false, "running": true, "role_id": role.id},
            {"id": "c", "text": "Review the change", "done": false, "role_id": role.id},
            {"id": "d", "text": "Write the notes", "done": false}
        ],
        "decisions": []
    }))?;
    host.store.save_task_plan(p.task.id, &plan)?;
    let planned = snapshot(&host)?.planned_roles;
    assert_eq!(planned.len(), 1);
    assert_eq!(planned[0].instructions, "Review the change");
    assert_eq!(planned[0].role.as_ref().unwrap().name, role.name);
    respond(&mut host, &pending)?;
    let done = wait(&host, |s| !s.running)?;
    assert!(done.planned_roles.is_empty());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn signed_out_lead_continues_on_another_model() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "signed-out")?;
    run(&mut host)?;
    let stopped = wait(&host, |s| !s.running)?;
    assert_eq!(
        stopped.lead_stop_reason,
        Some(app_core::LeadStopReason::SignedOut)
    );
    // The stopped Lead request waits to run again; it takes the new model.
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Ready);
    let other = p.fixture(FixtureProvider::Claude)?;
    host.dispatch(Request::Connect {
        client: other.configured(),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    let signed_out = host.settings.runtime.catalog[0].model.clone();
    let other = host
        .settings
        .runtime
        .catalog
        .iter()
        .find(|c| c.model.provider != signed_out.provider)
        .unwrap();
    let model = other.model.clone();
    let effort = match &other.effort {
        EffortSupport::Levels(levels) => Effort::Level(levels[0].clone()),
        _ => Effort::ModelDefined,
    };
    let current = snapshot(&host)?;
    let choice = |model: &ModelId| app_core::RoleModelChoice {
        role: "orchestrator".into(),
        model: model.clone(),
        effort: effort.clone(),
    };
    // A stale revision changes nothing.
    assert!(apply(
        &mut host,
        Action::ContinueOnModels {
            session: current.session.clone(),
            revision: current.revision,
            workflow_revision: current.workflow_revision - 1,
            models: vec![choice(&model)],
        }
    )
    .is_err());
    assert!(host.store.task_model_changes(p.task.id)?.is_empty());
    apply(
        &mut host,
        Action::ContinueOnModels {
            session: current.session.clone(),
            revision: current.revision,
            workflow_revision: current.workflow_revision,
            models: vec![choice(&model)],
        },
    )?;
    let resumed = wait(&host, |s| s.pending.is_some() || !s.running)?;
    assert_eq!(resumed.lead_stop_reason, None);
    let changes = host.store.task_model_changes(p.task.id)?;
    assert_eq!(changes.len(), 1);
    assert_eq!(
        (&changes[0].previous, &changes[0].model),
        (&signed_out, &model)
    );
    let lead = host
        .store
        .report(p.task.id)?
        .attempts
        .into_iter()
        .rev()
        .find(|a| a.attempt.parent_attempt.is_none())
        .unwrap();
    assert_eq!(lead.attempt.assignment.model, model);
    if resumed.running {
        apply(
            &mut host,
            Action::Cancel {
                session: resumed.session,
                revision: resumed.revision,
                workflow_revision: Some(resumed.workflow_revision),
                owner: resumed.recovery,
            },
        )?;
        wait(&host, |s| !s.running)?;
    }
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn task_view_exposes_only_current_native_steps() -> Result<()> {
    let (p, mut host) = fixture()?;
    response(
        &p,
        &host,
        flow::Action::Ask {
            question: "Inspect the saved plan".into(),
        },
    )?;
    let path = p.root.path().join("codex/workflow.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&path)?)?;
    data["native_plan"] = json!([
        {"step":"Inspect", "status":"completed"},
        {"step":"Implement", "status":"inProgress"},
        {"step":"Check", "status":"pending"}
    ]);
    data["wait_before_complete"] = json!(true);
    fs::write(path, serde_json::to_vec(&data)?)?;
    run(&mut host)?;
    let current = wait(&host, |s| s.native_plan.is_some())?;
    let plan = current.native_plan.unwrap();
    assert_eq!(plan.role, "orchestrator");
    assert_eq!(plan.steps[1].status, NativePlanStatus::InProgress);
    assert_eq!(plan.steps[2].status, NativePlanStatus::Pending);
    host.dispatch(Request::Detach {})?;
    let reattached = host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert_eq!(reattached["control"]["running"], true);
    assert_eq!(
        reattached["control"]["native_plan"],
        serde_json::to_value(&plan)?
    );
    fs::write(p.root.path().join("codex/turn-release"), "")?;
    let done = wait(&host, |s| !s.running && s.question.is_some())?;
    assert!(done.native_plan.is_none());
    let reopened = host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert!(reopened["control"].get("task_plan").is_none());
    assert!(reopened["control"]["native_plan"].is_null());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn structured_continue_uses_task_grant_with_live_desktop_policy() -> Result<()> {
    let (p, mut host) = fixture()?;
    let policy = serde_json::to_value(&host.settings.runtime.policy)?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    let limit = wait(&host, |s| s.waiting_until.is_some())?;
    let question = host.store.limit_question(p.task.id)?.unwrap();
    assert_eq!(question.reason, "The app usage cap has been reached.");
    assert!(question.text().contains("reached the usage limit"));
    response(
        &p,
        &host,
        flow::Action::Ask {
            question: "Finished under task exception".into(),
        },
    )?;
    fs::write(p.root.path().join("codex/native-quota"), "95")?;
    apply(
        &mut host,
        Action::AnswerLimit {
            session: limit.session,
            revision: limit.revision,
            workflow_revision: limit.workflow_revision,
            choice: LimitChoice::ContinueTo100,
            same_cause: false,
        },
    )?;
    let done = wait(&host, |s| {
        !s.running && s.question.as_deref() == Some("Finished under task exception")
    })?;
    assert!(done.limit_question.is_none());
    assert_eq!(serde_json::to_value(&host.settings.runtime.policy)?, policy);
    assert_eq!(host.store.report(p.task.id)?.attempts.len(), 1);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn saved_team_deletion_returns_current_crews_without_changing_history() -> Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    // New data has no team, and neither reply names a default one.
    assert_eq!(host.store.saved_crews()?, vec![]);
    let crews = host.dispatch(Request::Crews {})?;
    assert!(crews.get("default_team").is_none());
    assert!(host.home(None)?.get("default_team").is_none());
    let first = host.store.default_crew()?;
    let roles = host.store.roles()?;
    let task = host.store.create_task_with_saved_crew(
        "Pinned crew",
        workspace.path(),
        Some(first.reference.id),
    )?;
    let second = host.store.copy_crew(first.reference, "Second".into())?;
    let mut renamed = second.config.clone();
    renamed.name = "Renamed".into();
    let second_current = host.store.update_crew(second.reference, renamed)?;
    assert!(host
        .dispatch(Request::DeleteCrew {
            expected: second.reference,
        })
        .is_err());
    let deleted = host.dispatch(Request::DeleteCrew {
        expected: first.reference,
    })?;
    assert_eq!(deleted, host.dispatch(Request::Crews {})?);
    assert!(!deleted["crews"].as_array().unwrap().iter().any(
        |crew| crew["kind"] == "team" && crew["value"]["reference"]["id"] == first.reference.id
    ));
    assert_eq!(host.store.task_crew_revision(task.id)?, first);
    assert_eq!(host.store.roles()?, roles);
    // The last team can go too: Auto needs no saved team.
    let empty = host.dispatch(Request::DeleteCrew {
        expected: second_current.reference,
    })?;
    assert!(!empty["crews"]
        .as_array()
        .unwrap()
        .iter()
        .any(|crew| crew["kind"] == "team"));
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let reopened = AppHost::open(root.path())?;
    assert_eq!(reopened.crews()?, empty);
    assert_eq!(reopened.store.task_crew_revision(task.id)?, first);
    assert_eq!(reopened.store.roles()?, roles);
    Ok(())
}

#[test]
fn role_removal_and_team_membership_requests_preserve_pinned_tasks() -> Result<()> {
    let (p, mut host) = fixture()?;
    let lead = configured_host_lead(&mut host)?;
    let specialist = create_host_role(&mut host, "Designer")?;
    let crew: CrewRevision = serde_json::from_value(
        host.dispatch(Request::CreateCrewFromRoles {
            name: "Design".into(),
            bindings: [lead.reference, specialist.reference]
                .into_iter()
                .map(|role| RoleBinding {
                    role,
                    required: false,
                })
                .collect(),
            planner: Some(lead.reference.id),
        })?,
    )?;
    let task = host.store.create_task_with_saved_crew(
        "Pinned design",
        &p.workspace,
        Some(crew.reference.id),
    )?;
    assert!(host
        .dispatch(Request::DeleteRole {
            expected: specialist.reference
        })
        .is_err());
    assert!(host
        .dispatch(Request::DeleteRole {
            expected: lead.reference
        })
        .is_err());
    let binding = |role| RoleBinding {
        role,
        required: false,
    };
    assert!(host
        .dispatch(Request::UpdateCrewRoles {
            expected: crew.reference,
            bindings: vec![binding(specialist.reference)],
            planner: None,
        })
        .is_err());
    let updated: CrewRevision =
        serde_json::from_value(host.dispatch(Request::UpdateCrewRoles {
            expected: crew.reference,
            bindings: vec![binding(lead.reference)],
            planner: None,
        })?)?;
    assert_eq!(updated.config.name, crew.config.name);
    assert_eq!(updated.config.orchestrator, crew.config.orchestrator);
    assert_eq!(updated.config.instructions, crew.config.instructions);
    assert!(host
        .dispatch(Request::UpdateCrewRoles {
            expected: crew.reference,
            bindings: vec![binding(lead.reference)],
            planner: None,
        })
        .is_err());
    let added: CrewRevision = serde_json::from_value(host.dispatch(Request::UpdateCrewRoles {
        expected: updated.reference,
        bindings: vec![binding(lead.reference), binding(specialist.reference)],
        planner: None,
    })?)?;
    assert_eq!(added.config.roles.len(), 2);
    let removed: CrewRevision =
        serde_json::from_value(host.dispatch(Request::UpdateCrewRoles {
            expected: added.reference,
            bindings: vec![binding(lead.reference)],
            planner: None,
        })?)?;
    let crews = host.dispatch(Request::DeleteRole {
        expected: specialist.reference,
    })?;
    assert!(!crews["crews"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["kind"] == "role" && c["value"]["reference"]["id"] == specialist.reference.id));
    assert_eq!(
        host.store.task_crew_revision(task.id)?,
        host.store.crew_revision(crew.reference)?
    );
    assert!(host
        .dispatch(Request::UpdateCrewRoles {
            expected: removed.reference,
            bindings: vec![binding(lead.reference), binding(specialist.reference)],
            planner: None,
        })
        .is_err());
    assert!(host
        .dispatch(Request::UpdateRole {
            expected: specialist.reference,
            definition: specialist.definition
        })
        .is_err());
    assert!(host.store.report(task.id)?.attempts.is_empty());
    Ok(())
}

#[test]
fn platform_advertised_effort_can_be_saved_without_a_delegation_ban() -> Result<()> {
    let (p, mut host) = fixture()?;
    let model = host.settings.runtime.catalog[0].model.clone();
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let home = host.dispatch(Request::Home { before: None })?;
    assert!(host.settings.runtime.catalog[0]
        .unavailable_efforts
        .is_empty());
    assert!(home["catalog"][0].get("unavailable_efforts").is_none());
    let created: RoleRevision = serde_json::from_value(host.dispatch(Request::CreateRole {
        definition: RoleDefinition {
            description: None,
            name: "Platform effort".into(),
            model: Some(model),
            effort: Some("ultra".into()),
            ..lead.definition
        },
    })?)?;
    assert_eq!(created.definition.effort, Some("ultra".into()));
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let reopened = AppHost::open(p.root.path())?;
    assert!(
        matches!(&reopened.settings.runtime.catalog[0].effort, EffortSupport::Levels(levels) if levels.iter().any(|v| v == "ultra"))
    );
    assert_eq!(reopened.store.role_revision(created.reference)?, created);
    Ok(())
}

// Model a role saved before Computer Use was removed from the starter list.
fn saved_computer_use_role(host: &mut AppHost) -> Result<RoleRevision> {
    host.store.create_role(
        RoleDefinition {
            description: None,
            requires_computer_use: true,
            fresh_session: false,

            symbol: RoleSymbol::Cursor,
            model: Some(host.settings.runtime.catalog[0].model.clone()),
            effort: Some("high".into()),
            speed: Default::default(),
            name: "Computer Use".into(),
            instructions: "Inspect the running app with screen tools.".into(),
            functions: vec![],
        },
        &host.settings.runtime.catalog,
    )
}

#[test]
fn crew_and_task_replies_expose_core_tool_availability_for_each_role() -> Result<()> {
    let (p, mut host) = fixture()?;
    let lead = configured_host_lead(&mut host)?;
    let screen = saved_computer_use_role(&mut host)?;
    let mut definition = screen.definition.clone();
    definition.name = "Screen inspection".into();
    definition.symbol = RoleSymbol::Eye;
    let edited = host.dispatch(Request::UpdateRole {
        expected: screen.reference,
        definition,
    })?;
    let reason = serde_json::to_value(&screen)?["tool_unavailability"].clone();
    assert!(reason.as_str().unwrap().contains("Computer Use"));
    assert_eq!(edited["tool_unavailability"], reason);
    let screen: RoleRevision = serde_json::from_value(edited)?;
    let crew: CrewRevision =
        serde_json::from_value(host.dispatch(Request::CreateCrewFromRoles {
            name: "Display availability".into(),
            bindings: vec![
                host_lead_binding(lead.reference),
                RoleBinding {
                    role: screen.reference,
                    required: false,
                },
            ],
            planner: None,
        })?)?;
    let crews = host.dispatch(Request::Crews {})?;
    let rows = crews["crews"].as_array().unwrap();
    let role = rows
        .iter()
        .find(|r| r["kind"] == "role" && r["value"]["reference"]["id"] == screen.reference.id)
        .unwrap();
    assert_eq!(role["value"]["tool_unavailability"], reason);
    let saved = rows
        .iter()
        .find(|r| r["kind"] == "team" && r["value"]["reference"]["id"] == crew.reference.id)
        .unwrap();
    assert!(saved["value"]["config"]["roles"][0]
        .get("tool_unavailability")
        .unwrap()
        .is_null());
    assert_eq!(
        saved["value"]["config"]["roles"][1]["tool_unavailability"],
        reason
    );
    let crews = host.dispatch(Request::Home { before: None })?["teams"].clone();
    let listed = crews
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["reference"]["id"] == crew.reference.id)
        .unwrap();
    assert_eq!(listed["config"]["roles"], saved["value"]["config"]["roles"]);
    let home = host.home(None)?;
    let listed = home["teams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["reference"]["id"] == crew.reference.id)
        .unwrap();
    assert_eq!(listed["config"]["roles"], saved["value"]["config"]["roles"]);
    let workspace = p.root.path().join("availability");
    fs::create_dir(&workspace)?;
    let task = host.store.create_task_with_saved_crew(
        "Inspect availability",
        &workspace,
        Some(crew.reference.id),
    )?;
    host.dispatch(Request::PrepareTask { task_id: task.id })?;
    let session = snapshot(&host)?.session;
    let task_reply = host.dispatch(Request::TaskExecution {
        task_id: task.id,
        session,
    })?;
    let projected = host
        .store
        .task_crew_revision(task.id)?
        .crew_display_value()?;
    assert_eq!(
        projected["config"]["roles"],
        saved["value"]["config"]["roles"]
    );
    assert!(task_reply["members"][0].get("model").is_some());
    assert!(task_reply["members"][0].get("effort").is_some());
    assert!(task_reply.get("config").is_none());
    assert!(host.store.report(task.id)?.attempts.is_empty());
    Ok(())
}

// Read seeded historical attempts through the real host/store contract. This
// deliberately includes billing/models that current admission may not allow.
fn usage_contract_replies() -> Result<Vec<Value>> {
    let (p, mut host) = fixture()?;
    let db = rusqlite::Connection::open(&p.db)?;
    let mut replies = vec![host.dispatch(Request::OpenTask { task_id: p.task.id })?];
    assert_eq!(replies[0]["report"]["tokens"], json!([]));
    for (index, (provider, role, outcome)) in [
        ("primary", "implementation", Outcome::Failed),
        ("primary", "implementation", Outcome::Succeeded),
        ("primary", "review", Outcome::Failed),
        ("missing", "implementation", Outcome::Cancelled),
        ("fallback", "implementation", Outcome::Cancelled),
    ]
    .into_iter()
    .enumerate()
    {
        let mut attempt = Attempt {
            question_for: None,
            question_id: None,
            account_label: None,
            id: index as i64 + 1,
            task_id: p.task.id,
            assignment: Assignment {
                purpose: Some(Purpose::ReadOnly),
                model: ModelId {
                    provider: provider.into(),
                    account: "fixture".into(),
                    product: "subscription".into(),
                    model: "actual-model".into(),
                },
                selection: Some(ExecutionSelection {
                    preferences: ExecutionPreferences::default(),
                    effort: Effort::ModelDefined,
                    reason: "Historical fixture selection".into(),
                }),
                crew: None,
                role: role.into(),
                billing: if index == 3 {
                    Billing::Api
                } else {
                    Billing::Subscription
                },
                writes_workspace: false,
            },
            started_ms: 100,
            ended_ms: None,
            last_seq: 2,
            outcome: None,
            stop_requested: None,
            stop: None,
            reason: "Historical fixture".into(),
            previous_attempt: None,
            parent_attempt: None,
            previous_seq: None,
            input_checkpoint: None,
        };
        db.execute(
            "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
            rusqlite::params![attempt.id, p.task.id, serde_json::to_string(&attempt)?],
        )?;
        // Saved outer requests: two turns in the first attempt, one retry,
        // absent historical data, a known zero, and an uncertain failed send.
        if index != 2 {
            let state = json!({
                "turns_started": if index == 0 { 2 } else if index == 3 { 0 } else { 1 },
                "protocol_failed": index == 4,
            });
            db.execute(
                "INSERT INTO provider_states(attempt_id,data) VALUES(?1,?2)",
                rusqlite::params![attempt.id, state.to_string()],
            )?;
        }
        // Saved inputs: a lead turn and its repair, then a resumed worker
        // turn. The review attempt sent unknown turns without any record.
        let inputs: &[(bool, bool, bool)] = match index {
            0 => &[(true, false, false), (true, false, true)],
            1 => &[(false, true, false)],
            _ => &[],
        };
        for (turn, (lead, resumed, decision_repair)) in inputs.iter().enumerate() {
            let input = json!({"turn":turn + 1,"shape":"full","total_bytes":10,"session_bytes":123,"pieces":{"request":10},
                "resumed":resumed,"lead":lead,"purpose":"read_only","decision_repair":decision_repair});
            db.execute(
                "INSERT INTO prompt_inputs(attempt_id,turn,data) VALUES(?1,?2,?3)",
                rusqlite::params![attempt.id, turn as i64 + 1, input.to_string()],
            )?;
        }
        if matches!(index, 0 | 1 | 4) {
            let usage = Usage {
                meter: "same-meter-name-across-attempts".into(),
                model: "actual-model".into(),
                input_tokens: Some(if index == 0 {
                    150
                } else if index == 1 {
                    50
                } else {
                    20
                }),
                output_tokens: if index == 4 {
                    None
                } else {
                    Some(if index == 0 { 15 } else { 5 })
                },
                cached_input_tokens: Some(10),
                cache_creation_input_tokens: Some(3),
                reasoning_output_tokens: (index != 4).then_some(2),
                cost: (index != 4).then(|| Cost {
                    currency: if index == 0 { "USD" } else { "KRW" }.into(),
                    micros: 123,
                    basis: if index == 0 {
                        CostBasis::Reported
                    } else {
                        CostBasis::Estimated
                    },
                }),
                is_final: index != 4,
                context_tokens: None,
                context_window: None,
            };
            db.execute(
                "INSERT INTO usage(attempt_id,meter,data) VALUES(?1,?2,?3)",
                rusqlite::params![attempt.id, usage.meter, serde_json::to_string(&usage)?],
            )?;
        }
        let running = host.current(host.views.last().unwrap().0, None, None)?;
        assert!(running["report"]["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == provider)
            .unwrap()["tokens"]["incomplete"]
            .as_bool()
            .unwrap());
        replies.push(running);
        attempt.ended_ms = Some(200);
        attempt.outcome = Some(outcome);
        attempt.stop = Some(StopEvidence {
            scope: app_core::StopScope::AllWriters,
            provider_finished: true,
            owned_processes_stopped: true,
            external_writers_stopped: true,
            detail: "Historical supervisor evidence".into(),
            confirmed_by: None,
        });
        db.execute(
            "UPDATE attempts SET data=?1 WHERE id=?2",
            rusqlite::params![serde_json::to_string(&attempt)?, attempt.id],
        )?;
        let opened = host.dispatch(Request::OpenTask { task_id: p.task.id })?;
        {
            let polled = host.dispatch(Request::Poll {
                task_id: p.task.id,
                session: opened["control"]["session"].as_str().unwrap().into(),
                since_revision: None,
                report_revision: None,
            })?;
            assert_eq!(polled["report"], opened["report"]);
        }
        replies.push(opened);
    }
    let final_report = &replies.last().unwrap()["report"];
    let tokens = &final_report["tokens"];
    let subtotal = |provider: &str| {
        tokens
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == provider)
            .unwrap()["tokens"]
            .clone()
    };
    assert_eq!(
        subtotal("primary"),
        json!({"input_tokens":200,"output_tokens":20,"incomplete":true})
    );
    assert_eq!(
        subtotal("fallback"),
        json!({"input_tokens":20,"output_tokens":null,"incomplete":true})
    );
    assert_eq!(
        subtotal("missing"),
        json!({"input_tokens":null,"output_tokens":null,"incomplete":true})
    );
    assert_eq!(
        final_report["calls"],
        json!({"lead":2,"worker":1,"repairs":1,"resumed":1,"incomplete":true})
    );
    let attempts = final_report["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 5);
    assert!(attempts
        .iter()
        .all(|attempt| attempt.get("inputs").is_none()));
    assert!(final_report
        .get("external_service_costs_included")
        .is_none());
    let preserved: Value = serde_json::to_value(host.store.report(p.task.id)?)?;
    assert_eq!(preserved["attempts"][0]["inputs"][0]["session_bytes"], 123);
    assert_eq!(
        preserved["attempts"][0]["inputs"][0]["pieces"],
        json!({"request":10})
    );
    let persisted: String = db.query_row(
        "SELECT data FROM prompt_inputs WHERE attempt_id=1 AND turn=1",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(
        serde_json::from_str::<Value>(&persisted)?["session_bytes"],
        123
    );

    assert_eq!(
        attempts
            .iter()
            .map(|a| a["submitted_turns"].clone())
            .collect::<Vec<_>>(),
        vec![json!(2), json!(1), Value::Null, json!(0), Value::Null]
    );
    assert_eq!(attempts[0]["attempt"]["outcome"], "Failed");
    assert_eq!(attempts[0]["usage"][0]["cost"]["basis"], "Reported");
    assert_eq!(attempts[1]["usage"][0]["cost"]["basis"], "Estimated");
    assert_eq!(attempts[2]["usage"], json!([]));
    assert_eq!(attempts[3]["usage"], json!([]));
    assert_eq!(attempts[4]["attempt"]["outcome"], "Cancelled");
    assert!(attempts[4]["usage"][0]["cost"].is_null());
    assert_eq!(attempts[4]["usage"][0]["is_final"], false);
    host.dispatch(Request::Shutdown {})?;
    Ok(replies)
}

#[test]
fn task_usage_contract_preserves_failed_cancelled_and_missing_reports() -> Result<()> {
    usage_contract_replies()?;
    Ok(())
}

#[test]
fn role_speed_defaults_overrides_and_task_snapshots_remain_independent() -> Result<()> {
    let (_p, mut host) = fixture()?;
    host.settings.runtime.catalog[0].speeds = vec![Speed::Standard, Speed::Fast];
    host.settings.runtime.catalog[0].unavailable_speeds = vec![UnavailableSpeed {
        value: Speed::Ultrafast,
    }];
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = lead.definition.clone();
    definition.model = Some(host.settings.runtime.catalog[0].model.clone());
    definition.effort = Some("high".into());
    definition.speed = Speed::Fast;
    let role: RoleRevision = serde_json::from_value(host.dispatch(Request::UpdateRole {
        expected: lead.reference,
        definition: definition.clone(),
    })?)?;
    let crew = host.store.create_crew_from_roles(
        "speed crew".into(),
        &[RoleBinding {
            role: role.reference,
            required: false,
        }],
        None,
    )?;
    let id = crew.config.roles[0].id.clone();
    let workspace = tempfile::tempdir()?;
    host.store.set_default_crew(crew.reference.id)?;
    let task = host.store.create_task("pin speed", workspace.path())?;
    assert_eq!(
        host.store
            .task_crew_revision(task.id)?
            .config
            .execution_preferences(&id, None)?
            .speed,
        Speed::Fast
    );
    definition.speed = Speed::Standard;
    let changed = host.store.update_role(
        role.reference,
        definition.clone(),
        &host.settings.runtime.catalog,
    )?;
    assert_eq!(
        host.store
            .task_crew_revision(task.id)?
            .config
            .execution_preferences(&id, None)?
            .speed,
        Speed::Fast
    );
    let current = host
        .store
        .saved_crews()?
        .into_iter()
        .find(|t| t.reference.id == crew.reference.id)
        .unwrap();
    assert_eq!(
        current.config.execution_preferences(&id, None)?.speed,
        Speed::Standard
    );
    definition.speed = Speed::Fast;
    let changed = host.store.update_role(
        changed.reference,
        definition.clone(),
        &host.settings.runtime.catalog,
    )?;
    let current = host
        .store
        .saved_crews()?
        .into_iter()
        .find(|t| t.reference.id == crew.reference.id)
        .unwrap();
    assert_eq!(
        current.config.execution_preferences(&id, None)?.speed,
        Speed::Fast
    );
    definition.speed = Speed::Ultrafast;
    assert!(host
        .dispatch(Request::UpdateRole {
            expected: changed.reference,
            definition
        })
        .is_err());
    assert_eq!(host.store.crew_revision(current.reference)?, current);
    Ok(())
}

fn init_creation_project(p: &Project) -> Result<()> {
    fs::write(p.workspace.join("tracked.txt"), "base\n")?;
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["add", "tracked.txt"],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "base",
        ],
        vec!["checkout", "-qb", "feature"],
    ] {
        let out = std::process::Command::new("/usr/bin/git")
            .current_dir(&p.workspace)
            .args(args)
            .output()?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    fs::write(p.workspace.join("tracked.txt"), "dirty\n")?;
    Ok(())
}
fn begin_folderless_creation(host: &mut AppHost) -> Result<String> {
    let crew = host.store.default_crew()?.reference;
    let response = host.create_task(
        None,
        String::new(),
        "Inspect independently".into(),
        vec![],
        CrewSelection::Saved { crew },
    )?;
    Ok(response["operation_id"].as_str().unwrap().to_owned())
}

fn begin_creation(host: &mut AppHost, project: &Path, base: Option<&str>) -> Result<String> {
    // Exercise the worker even if the project changed after the host checked it.
    let crew = host.store.default_crew()?.reference;
    let response = host.create_task(
        Some(project.to_path_buf()),
        base.unwrap_or_default().into(),
        "Inspect independently".into(),
        vec![],
        CrewSelection::Saved { crew },
    )?;
    assert_eq!(response["state"], "preparing");
    assert_eq!(response["progress"]["phase"], "preparing");
    assert_eq!(response["progress"]["stage"], "prepare");
    Ok(response["operation_id"].as_str().unwrap().to_owned())
}
/// The saved Lead role, working alone.
fn lead_alone(host: &AppHost) -> Result<Who> {
    Ok(Who::Role {
        id: host
            .store
            .roles()?
            .into_iter()
            .find(|r| r.definition.name == "Lead")
            .context("The Lead role is missing")?
            .reference
            .id,
    })
}

fn finish_creation(host: &mut AppHost, id: &str) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let value = host.dispatch(Request::PollTaskCreation {
            operation_id: id.into(),
        })?;
        if ["ready", "cancelled", "failed"].contains(&value["state"].as_str().unwrap_or("")) {
            return Ok(value);
        }
        ensure!(
            Instant::now() < deadline,
            "creation did not finish: {value}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn automatic_creation_uses_default_or_chosen_branch_and_reopening_reuses_workspace() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    init_creation_project(&p)?;
    let project = p.workspace.canonicalize()?;
    let key = project.to_str().unwrap();
    project_edit_test(
        &mut host,
        ProjectEdit::RenameProject {
            project: project.clone(),
            name: Some("Git project".into()),
        },
    )?;
    // Filling the existing recent menu must not evict another project's preferences.
    host.settings.projects = (0..20)
        .map(|n| p.root.path().join(format!("old-{n}")))
        .collect();
    let oldest = host.settings.projects[19].clone();
    project_edit_test(
        &mut host,
        ProjectEdit::RenameProject {
            project: oldest.clone(),
            name: Some("Old project".into()),
        },
    )?;
    for (base, expected) in [(None, "main"), (Some("feature"), "feature")] {
        project_edit_test(
            &mut host,
            ProjectEdit::SetProjectHidden {
                project: project.clone(),
                hidden: true,
            },
        )?;
        let id = begin_creation(&mut host, &p.workspace, base)?;
        assert_eq!(host.home(None)?["project_preferences"][key]["hidden"], true);
        let done = finish_creation(&mut host, &id)?;
        assert_eq!(done["state"], "ready", "{done}");
        assert_eq!(
            done["result"]["home"]["project_preferences"][key],
            json!({"display_name": "Git project", "hidden": false})
        );
        assert!(!host.settings.projects.contains(&oldest));
        assert_eq!(
            host.home(None)?["project_preferences"][oldest.to_str().unwrap()]["display_name"],
            "Old project"
        );
        assert_eq!(done["result"]["git_start"]["base_branch"], expected);
        assert_eq!(done["result"]["git_start"]["uncommitted"], 1);
        let task_id = done["result"]["task_id"].as_i64().unwrap();
        let task = host.store.task(task_id)?;
        assert_ne!(task.workspace, p.workspace);
        assert_eq!(
            fs::read_to_string(task.workspace.join("tracked.txt"))?,
            "base\n"
        );
        let stopped = wait(&host, |s| s.waiting_until.is_some())?;
        apply(
            &mut host,
            Action::AnswerLimit {
                session: stopped.session,
                revision: stopped.revision,
                workflow_revision: stopped.workflow_revision,
                choice: LimitChoice::Stop,
                same_cause: false,
            },
        )?;
        assert_eq!(finish_creation(&mut host, &id)?, done);
        host.dispatch(Request::Detach {})?;
        host.dispatch(Request::OpenTask { task_id })?;
        assert_eq!(host.store.task(task_id)?.workspace, task.workspace);
        wait(&host, |s| !s.running)?;
    }
    assert_eq!(
        fs::read_to_string(p.workspace.join("tracked.txt"))?,
        "dirty\n"
    );
    Ok(())
}

#[test]
fn automatic_creation_cancellation_are_scoped_to_one_request() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    init_creation_project(&p)?;
    let project = p.workspace.canonicalize()?;
    let key = project.to_str().unwrap();
    project_edit_test(
        &mut host,
        ProjectEdit::SetProjectHidden {
            project: project.clone(),
            hidden: true,
        },
    )?;
    let invalid = begin_creation(&mut host, &project, Some("refs/heads/missing"))?;
    let failed = finish_creation(&mut host, &invalid)?;
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["progress"]["stage"], "prepare", "{failed}");
    let git_error = failed["git_error"].as_str().unwrap_or_default();
    assert_eq!(git_error, "fatal: Needed a single revision", "{failed}");
    assert_eq!(failed["git_failure"], "other", "{failed}");
    assert!(failed["error"].as_str().unwrap().contains(git_error));
    assert_eq!(host.home(None)?["project_preferences"][key]["hidden"], true);
    let original_view = host.views.last().map(|v| v.0);
    let id = begin_creation(&mut host, &p.workspace, None)?;
    host.dispatch(Request::CancelTaskCreation {
        operation_id: id.clone(),
    })?;
    let cancelled = finish_creation(&mut host, &id)?;
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    assert_eq!(host.home(None)?["project_preferences"][key]["hidden"], true);
    assert_eq!(host.views.last().map(|v| v.0), original_view);
    assert!(!host.runtime.has_active_work());
    assert!(serde_json::from_value::<Request>(
        json!({"op":"continue_without_worktree","operation_id":id})
    )
    .is_err());
    let id = begin_creation(&mut host, &p.workspace, None)?;
    host.creation.as_ref().unwrap().wait_for_result()?;
    host.dispatch(Request::CancelTaskCreation {
        operation_id: id.clone(),
    })?;
    assert_eq!(finish_creation(&mut host, &id)?["state"], "cancelled");
    assert_eq!(
        fs::read_to_string(p.workspace.join("tracked.txt"))?,
        "dirty\n"
    );
    Ok(())
}

#[test]
fn a_project_without_git_never_runs_in_the_original_folder() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    let project = p.workspace.canonicalize()?;
    project_edit_test(
        &mut host,
        ProjectEdit::SetProjectHidden {
            project: project.clone(),
            hidden: true,
        },
    )?;
    init_creation_project(&p)?;
    assert!(host.store.git_source_summary(&project)?.is_some());
    fs::rename(project.join(".git"), project.join("saved-git"))?;
    let id = begin_creation(&mut host, &p.workspace, None)?;
    let done = finish_creation(&mut host, &id)?;
    assert_eq!(done["state"], "failed", "{done}");
    assert!(done["retained_task_id"].is_null());
    assert!(done["error"]
        .as_str()
        .unwrap()
        .contains("no longer a Git repository"));
    assert_eq!(
        host.home(None)?["project_preferences"][project.to_str().unwrap()]["hidden"],
        true
    );
    assert!(!host.runtime.has_active_work());
    fs::rename(project.join("saved-git"), project.join(".git"))?;
    let crew = host.store.default_crew()?.reference;
    let response = create_selected_task(
        &mut host,
        Some(p.workspace.clone()),
        "".into(),
        CrewSelection::Saved { crew },
        "New Git task".into(),
    )?;
    assert!(host
        .store
        .git_workspace(response["task_id"].as_i64().unwrap())?
        .is_some());
    wait(&host, settled)?;
    Ok(())
}

#[test]
fn shutdown_joins_pending_creation_and_keeps_it_out_of_execution() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let id = begin_creation(&mut host, &p.workspace, None)?;
    host.creation.as_ref().unwrap().wait_for_result()?;
    let task_id = host
        .creation
        .as_ref()
        .unwrap()
        .control
        .snapshot()
        .task_id
        .unwrap();
    let preview = host.dispatch(Request::ShutdownStatus {})?;
    assert_eq!(preview["creating_task"], true);
    assert_eq!(preview["running_tasks"], 0);
    host.dispatch(Request::Shutdown {})?;
    assert!(host.store.task(task_id).is_err());
    assert!(host
        .store
        .trashed_tasks(None, 100)?
        .iter()
        .any(|row| row.task.id == task_id));
    assert!(!host.runtime.has_active_work());
    assert!(host
        .dispatch(Request::PollTaskCreation { operation_id: id })
        .is_err());
    Ok(())
}

#[test]
fn pending_creation_cannot_be_prepared_or_trashed_through_saved_task_routes() -> Result<()> {
    let (p, mut host) = fixture()?;
    for git in [false, true] {
        if git {
            init_creation_project(&p)?;
        }
        let id = if git {
            begin_creation(&mut host, &p.workspace, None)?
        } else {
            begin_folderless_creation(&mut host)?
        };
        host.creation.as_ref().unwrap().wait_for_result()?;
        let task_id = host
            .creation
            .as_ref()
            .unwrap()
            .control
            .snapshot()
            .task_id
            .unwrap();
        // The home list can see this saved task before the creation result is accepted.
        assert!(host.store.task(task_id).is_ok());
        assert!(
            host.dispatch(Request::PrepareTask { task_id }).is_err(),
            "pending creation was prepared through the saved-task route"
        );
        assert!(host.dispatch(Request::OpenTask { task_id }).is_err());
        assert!(host.dispatch(Request::TrashTask { task_id }).is_err());
        assert!(host.store.workflow(task_id)?.is_none());
        // Existing tasks remain available while a different task is being created.
        host.dispatch(Request::OpenTask { task_id: p.task.id })?;
        host.dispatch(Request::CancelTaskCreation {
            operation_id: id.clone(),
        })?;
        assert_eq!(finish_creation(&mut host, &id)?["state"], "cancelled");
        assert!(!host.runtime.has_active_work());
    }
    Ok(())
}

#[test]
fn shutdown_with_unaccepted_creation_retries_runtime_failure_before_trashing() -> Result<()> {
    // A pending native approval holds the workspace lease. The new folderless
    // task has its own workspace.
    {
        let (p, mut host) = fixture()?;
        command(&p, &host, "print('check')")?;
        run(&mut host)?;
        wait(&host, |s| s.pending.is_some())?;
        let _id = begin_folderless_creation(&mut host)?;
        host.creation.as_ref().unwrap().wait_for_result()?;
        let task_id = host
            .creation
            .as_ref()
            .unwrap()
            .control
            .snapshot()
            .task_id
            .unwrap();
        let db = rusqlite::Connection::open(&p.db)?;
        db.execute_batch("CREATE TRIGGER reject_cancel BEFORE INSERT ON events WHEN NEW.kind='stop_requested' BEGIN SELECT RAISE(FAIL,'injected'); END;")?;
        assert!(host.dispatch(Request::Shutdown {}).is_err());
        assert!(AppHost::open(p.root.path()).is_err());
        assert!(!snapshot(&host)?.running);
        assert!(host.runtime.has_active_work());
        // Cleanup waits for runtime cancellation to be durably confirmed.
        assert!(host.store.task(task_id).is_ok());
        db.execute_batch("DROP TRIGGER reject_cancel;")?;
        host.dispatch(Request::Shutdown {})?;
        assert!(!host.runtime.has_active_work());
        assert!(host
            .store
            .trashed_tasks(None, 100)?
            .iter()
            .any(|row| row.task.id == task_id));
        host.dispatch(Request::Shutdown {})?;
    }
    Ok(())
}

#[test]
fn creation_commit_failure_releases_the_unpublished_task_reservation() -> Result<()> {
    for git in [false, true] {
        let (p, mut host) = fixture()?;
        if git {
            init_creation_project(&p)?;
        }
        let db = rusqlite::Connection::open(&p.db)?;
        db.execute_batch("CREATE TABLE rejected_creation(task_id INTEGER REFERENCES tasks(id) DEFERRABLE INITIALLY DEFERRED); CREATE TRIGGER reject_creation_commit AFTER INSERT ON tasks BEGIN INSERT INTO rejected_creation VALUES(-1); END;")?;
        let id = if git {
            begin_creation(&mut host, &p.workspace, None)?
        } else {
            begin_folderless_creation(&mut host)?
        };
        let result = finish_creation(&mut host, &id)?;
        assert_eq!(result["state"], "failed");
        assert!(result["retained_task_id"].is_null(), "{result}");
        assert!(host
            .creation
            .as_ref()
            .unwrap()
            .control
            .snapshot()
            .task_id
            .is_none());
        host.dispatch(Request::Shutdown {})?;
    }
    Ok(())
}

/// Reads Home until `ready` accepts it.
fn until(host: &mut AppHost, ready: impl Fn(&AppHost, &Value) -> bool) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let home = host.dispatch(Request::Home { before: None })?;
        if ready(host, &home) {
            return Ok(home);
        }
        ensure!(Instant::now() < deadline, "Home did not settle: {home}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The provider's latest connection check in Home, or null.
fn connection_check<'a>(home: &'a Value, provider: &str) -> &'a Value {
    home["connection_checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|c| c["provider"] == provider))
        .unwrap_or(&Value::Null)
}

fn connection_result(host: &mut AppHost) -> Result<Value> {
    until(host, |_, home| {
        matches!(
            home["connection_checks"][0]["stage"].as_str(),
            Some("connected" | "failed" | "cancelled")
        )
    })
}

fn assert_connection_update_preserves_settings(
    before: &[u8],
    after: &[u8],
    account: usize,
) -> Result<()> {
    let mut before: Value = serde_json::from_slice(before)?;
    let mut after: Value = serde_json::from_slice(after)?;
    for settings in [&mut before, &mut after] {
        let client = settings["runtime"]["clients"][account]
            .as_object_mut()
            .context("the saved account is an object")?;
        for field in [
            "connection_evidence",
            "connection_checked_at_ns",
            "connection_error",
            "connection_failure",
            "compatibility",
        ] {
            client.remove(field);
        }
    }
    assert_eq!(
        after, before,
        "a connection check must preserve user settings"
    );
    Ok(())
}

fn runtime_check_connection_result(cancel: bool) -> Result<Value> {
    let (p, mut host) = fixture()?;
    let client = host.settings.runtime.clients[0].clone();
    let root = client.executable.parent().unwrap();
    let saved = fs::read(p.root.path().join("settings.json"))?;
    fs::write(root.join("mode"), "pause-runtime-check")?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 50.,
        limits: BTreeMap::new(),
    })?;
    let until = Instant::now() + Duration::from_secs(10);
    while !root.join("runtime-ready").exists() {
        ensure!(Instant::now() < until, "runtime check did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        host.dispatch(Request::Home { before: None })?["connection_checks"][0]["stage"],
        "checking_login"
    );
    if cancel {
        // Another provider's cancel leaves this check running.
        host.dispatch(Request::CancelConnection {
            provider: Provider::Claude,
        })?;
        assert!(!host.connection.cancelled());
        host.dispatch(Request::CancelConnection {
            provider: Provider::Codex,
        })?;
    }
    // Closing the peer after cancellation must not turn it into a runtime failure.
    fs::write(root.join("runtime-release"), "")?;
    let done = connection_result(&mut host)?;
    let after = fs::read(p.root.path().join("settings.json"))?;
    if cancel {
        assert_eq!(after, saved);
    } else {
        assert_connection_update_preserves_settings(&saved, &after, 0)?;
        let client = &host.settings.runtime.clients[0];
        assert!(client.compatibility.is_none());
        assert!(
            client.connection_error.as_ref().is_some_and(
                |reason| reason.contains("code-mode host handshake and runtime identity")
            )
        );
    }
    assert!(!host.connection.busy());
    assert!(!root.join("turn-requests").exists());
    Ok(done)
}

#[test]
fn cancelled_connection_suppresses_runtime_errors_but_failure_keeps_its_reason() -> Result<()> {
    let cancelled = runtime_check_connection_result(true)?;
    assert_eq!(cancelled["connection_checks"][0]["stage"], "cancelled");
    assert!(cancelled["connection_checks"][0]["error"].is_null());
    assert!(cancelled["connection_checks"][0]["failure"].is_null());
    assert!(cancelled["connection_checks"][0]["failed_stage"].is_null());
    assert_eq!(
        cancelled["connection_checks"][0]["stages"],
        json!(["finding_executable", "checking_login", "cancelled"])
    );
    let failed = runtime_check_connection_result(false)?;
    assert_eq!(failed["connection_checks"][0]["stage"], "failed");
    assert_eq!(
        failed["connection_checks"][0]["failed_stage"],
        "checking_login"
    );
    assert!(failed["connection_checks"][0]["error"]
        .as_str()
        .unwrap()
        .contains("code-mode host handshake and runtime identity"));
    // A check of the tested version that fails names no version or command,
    // and the saved account carries the same kind.
    assert_eq!(
        failed["connection_checks"][0]["failure"],
        json!({
            "kind": "check_failed",
            "cli_text": "Codex runtime check could not locate the running app-server: provider event stream closed: provider event stream closed",
        })
    );
    assert_eq!(
        failed["clients"][0]["connection_failure"],
        failed["connection_checks"][0]["failure"]
    );
    Ok(())
}

#[test]
fn cancelling_a_queued_check_ends_only_that_provider() -> Result<()> {
    let (_p, mut host) = fixture()?;
    let root = host.settings.runtime.clients[0]
        .executable
        .parent()
        .unwrap()
        .to_path_buf();
    fs::write(root.join("mode"), "pause-runtime-check")?;
    let begin = |provider, executable: Option<PathBuf>| Request::BeginConnection {
        account: None,
        provider,
        executable,
        workspace: None,
        max_percent: 50.,
        limits: BTreeMap::new(),
    };
    host.dispatch(begin(Provider::Codex, None))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("runtime-ready").exists() {
        ensure!(Instant::now() < deadline, "runtime check did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    // A path that cannot run, should the queued check ever start.
    let queued = host.dispatch(begin(Provider::Claude, Some("/nonexistent/claude".into())))?;
    let stage = |home: &Value, provider: &str| connection_check(home, provider)["stage"].clone();
    assert_eq!(stage(&queued, "claude"), "finding_executable");
    let cancelled = host.dispatch(Request::CancelConnection {
        provider: Provider::Claude,
    })?;
    assert_eq!(stage(&cancelled, "claude"), "cancelled");
    assert_eq!(stage(&cancelled, "codex"), "checking_login");
    assert!(!host.connection.cancelled());
    fs::write(root.join("runtime-release"), "")?;
    let done = until(&mut host, |_, home| {
        stage(home, "codex") != "checking_login"
    })?;
    assert_eq!(stage(&done, "codex"), "failed");
    assert_eq!(stage(&done, "claude"), "cancelled");
    assert!(!host.connection.busy());
    Ok(())
}

#[test]
fn sign_in_runs_the_clis_own_login_then_checks_the_account_again() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (_p, mut host) = fixture()?;
    let client = host.settings.runtime.clients[0].clone();
    let root = client
        .executable
        .parent()
        .context("the fixture CLI has a folder")?;
    fs::write(root.join("mode"), "signed-out")?;
    // The CLI's own login signs it in; everything else is the fixture.
    let wrapper = root.join("codex-with-login");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\n[ \"$1\" = login ] && {{ : > '{}'; exit 0; }}\nexec '{}' \"$@\"\n",
            root.join("mode").display(),
            client.executable.display()
        ),
    )?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))?;
    host.settings.runtime.clients[0].executable = wrapper;
    // An account Bremen does not have is refused before any CLI starts.
    assert!(host
        .dispatch(Request::SignIn {
            provider: Provider::Codex,
            account: Some("missing".into()),
        })
        .is_err());
    let home = host.dispatch(Request::SignIn {
        provider: Provider::Codex,
        account: client.account.clone(),
    })?;
    assert_eq!(home["sign_in"]["running"], true);
    let home = until(&mut host, |_, home| {
        home["sign_in"].is_null()
            && home["connection_checks"][0]["stage"].as_str() == Some("connected")
    })?;
    assert!(home["clients"][0]["connection_error"].is_null());
    assert!(!host.sign_in.busy());
    Ok(())
}

#[test]
fn a_cli_with_no_saved_account_signs_in_through_bremens_copy() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (_p, mut host) = fixture()?;
    host.settings.runtime.clients.clear();
    let sign_in = |host: &mut AppHost| {
        host.dispatch(Request::SignIn {
            provider: Provider::Codex,
            account: None,
        })
    };
    let error = sign_in(&mut host).expect_err("no copy yet").to_string();
    assert!(error.contains("still installing Codex"), "{error}");

    let copies = host.directory.join("clis");
    let copy = copies.join("codex/0.173.0/bin/codex");
    let ran = host.directory.join("copy-signed-in");
    fs::create_dir_all(copy.parent().unwrap())?;
    fs::write(
        &copy,
        format!("#!/bin/sh\n[ \"$1\" = login ] && : > '{}'\n", ran.display()),
    )?;
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o755))?;
    fs::write(
        copies.join("state.json"),
        r#"{"current":{"codex":"0.173.0"}}"#,
    )?;
    host.cli_copies = crate::cli_copies::CliCopies::open(
        &host.directory,
        crate::cli_release::Sources::official(),
    );
    sign_in(&mut host)?;
    until(&mut host, |_, home| home["sign_in"]["running"] != true)?;
    assert!(ran.exists(), "the sign-in ran Bremen's copy");
    Ok(())
}

#[test]
fn a_failed_connection_names_its_kind_and_the_command_that_fixes_it() -> Result<()> {
    let (_p, mut host) = fixture()?;
    let client = host.settings.runtime.clients[0].clone();
    let root = client.executable.parent().unwrap();
    for (mode, kind) in [("signed-out", "signed_out"), ("apikey", "wrong_account")] {
        fs::write(root.join("mode"), mode)?;
        host.dispatch(Request::BeginConnection {
            account: client.account.clone(),
            provider: Provider::Codex,
            executable: None,
            workspace: None,
            max_percent: 50.,
            limits: BTreeMap::new(),
        })?;
        connection_result(&mut host)?;
        let home = host.dispatch(Request::Home { before: None })?;
        let failure = &home["connection_checks"][0]["failure"];
        assert_eq!(failure["kind"], kind, "{mode}");
        assert_eq!(failure["command"], "codex login", "{mode}");
        assert_eq!(home["clients"][0]["connection_failure"], *failure, "{mode}");
    }
    // A chosen path that does not run is a missing CLI, with no command.
    fs::write(root.join("mode"), "")?;
    host.dispatch(Request::BeginConnection {
        account: client.account.clone(),
        provider: Provider::Codex,
        executable: Some("/nonexistent/codex".into()),
        workspace: None,
        max_percent: 50.,
        limits: BTreeMap::new(),
    })?;
    let missing = connection_result(&mut host)?;
    assert_eq!(
        missing["connection_checks"][0]["failure"],
        json!({"kind": "cli_missing"})
    );
    assert_eq!(
        missing["connection_checks"][0]["error"],
        "The selected CLI path is missing or not executable: /nonexistent/codex"
    );
    Ok(())
}

#[test]
fn shutdown_stops_running_work_before_waiting_for_connection_metadata() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (p, mut host) = chat_fixture()?;
    let stalled = p.root.path().join("stalled-cli");
    let release = p.root.path().join("release-metadata");
    fs::write(
        &stalled,
        format!(
            "#!/bin/sh\nwhile [ ! -f '{}' ]; do /bin/sleep .05; done\n",
            release.display()
        ),
    )?;
    fs::set_permissions(&stalled, fs::Permissions::from_mode(0o700))?;
    command(&p, &host, "import time; open('started','w').close(); time.sleep(1); open('late-write','w').close(); time.sleep(30)")?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: Some(stalled),
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    run(&mut host)?;
    let pending = wait(&host, |snapshot| snapshot.pending.is_some())?;
    respond(&mut host, &pending)?;
    let until = Instant::now() + Duration::from_secs(10);
    while !p.workspace.join("started").exists() {
        ensure!(Instant::now() < until, "writer did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    let unblock = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        fs::write(release, "")
    });
    let shutdown = host.dispatch(Request::Shutdown {});
    unblock.join().unwrap()?;
    shutdown?;
    assert!(!host.runtime.has_active_work());
    assert!(!p.workspace.join("late-write").exists());
    Ok(())
}

#[test]
fn connection_progress_arrives_before_metadata_finishes_and_preserves_policy() -> Result<()> {
    let (p, mut host) = fixture()?;
    let client = host.settings.runtime.clients[0].clone();
    let root = client.executable.parent().unwrap();
    let saved = fs::read(p.root.path().join("settings.json"))?;
    fs::write(root.join("mode"), "pause-model-list")?;
    let begin = host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 50.,
        limits: BTreeMap::new(),
    })?;
    assert_eq!(
        begin["connection_checks"][0]["stages"][0],
        "finding_executable"
    );
    let until = Instant::now() + Duration::from_secs(10);
    while !root.join("models-ready").exists() {
        ensure!(Instant::now() < until, "model metadata did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    let during = host.dispatch(Request::Home { before: None })?;
    assert_eq!(during["connection_checks"][0]["stage"], "loading_models");
    assert_eq!(
        during["connection_checks"][0]["stages"],
        json!(["finding_executable", "checking_login", "loading_models"])
    );
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
    fs::write(root.join("models-release"), "")?;
    let done = connection_result(&mut host)?;
    assert_eq!(done["connection_checks"][0]["stage"], "connected");
    assert_eq!(
        done["connection_checks"][0]["cli_version"],
        support::Provider::Codex.fixture_version()
    );
    assert_eq!(
        done["connection_checks"][0]["compatibility"]["status"],
        "tested_version"
    );
    assert_connection_update_preserves_settings(
        &saved,
        &fs::read(p.root.path().join("settings.json"))?,
        0,
    )?;
    let codex = done["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["provider"] == "codex")
        .unwrap();
    assert_eq!(
        codex["inheritance"],
        done["connection_checks"][0]["inheritance"]
    );
    assert!(!root.join("turn-requests").exists());
    Ok(())
}

#[test]
fn connection_evidence_is_saved_per_account_and_home_does_not_probe_cli() -> Result<()> {
    let (p, mut host) = fixture()?;
    let initial = host.home(None)?;
    assert_eq!(
        initial["clients"][0]["cli_version"],
        support::Provider::Codex.fixture_version()
    );
    assert_eq!(
        initial["clients"][0]["compatibility"]["status"],
        "tested_version"
    );
    let (fixture_provider, provider) = (FixtureProvider::Claude, Provider::Claude);
    let client = p.fixture(fixture_provider)?;
    let connected = host.connect(
        Client::new(provider, client.executable),
        Some(&p.workspace),
        90.,
        &BTreeMap::new(),
    )?;
    let saved = connected["home"]["clients"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert!(saved["cli_version"]
        .as_str()
        .is_some_and(|version| !version.is_empty()));
    assert_eq!(saved["compatibility"]["status"], "tested_version");
    for key in [
        "cli_version",
        "compatibility",
        "model_catalog",
        "observations",
    ] {
        assert!(connected.get(key).is_none(), "{key}");
    }
    let before = host.home(None)?;
    let other_accounts: Vec<_> = before["clients"].as_array().unwrap()[1..].to_vec();
    p.mode(FixtureProvider::Codex, "version-0.153.4")?;
    host.dispatch(Request::BeginConnection {
        account: host.settings.runtime.clients[0].account.clone(),
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    let connected = connection_result(&mut host)?;
    let clients = connected["clients"].as_array().unwrap();
    assert_eq!(clients[1..], other_accounts);
    assert_eq!(clients[0]["cli_version"], "0.153.4");
    assert_eq!(
        clients[0]["compatibility"],
        connected["connection_checks"][0]["compatibility"]
    );
    assert_eq!(
        clients[0]["compatibility"]["status"],
        "capabilities_verified"
    );
    host.dispatch(Request::Shutdown {})?;
    drop(host);

    let mut reopened = AppHost::open(p.root.path())?;
    // Startup checks CLI versions once. Wait for that independent check before
    // watching for launches caused by Home reads.
    let until = Instant::now() + Duration::from_secs(60);
    while reopened.cli_checks.busy() {
        reopened.dispatch(Request::Home { before: None })?;
        ensure!(Instant::now() < until, "startup CLI checks did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
    let marker = p.root.path().join("unexpected-cli-probe");
    for client in clients {
        support::fixture_cache::replace(
            Path::new(client["executable"].as_str().unwrap()),
            &format!("#!/bin/sh\n/usr/bin/touch '{}'\nexit 1\n", marker.display()),
        )?;
    }
    for _ in 0..2 {
        let home = reopened.dispatch(Request::Home { before: None })?;
        assert!(home["connection_checks"][0].is_null());
        assert_eq!(home["clients"], connected["clients"]);
    }
    assert!(!marker.exists());
    Ok(())
}

#[test]
fn old_account_settings_have_no_connection_evidence() -> Result<()> {
    let (p, mut host) = fixture()?;
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let path = p.root.path().join("settings.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let client = saved["runtime"]["clients"][0].as_object_mut().unwrap();
    client.remove("cli_version");
    client.remove("compatibility");
    let legacy = serde_json::to_vec(&saved)?;
    fs::write(&path, &legacy)?;
    let mut reopened = AppHost::open(p.root.path())?;
    let home = reopened.dispatch(Request::Home { before: None })?;
    assert!(reopened.settings.runtime.clients[0].cli_version.is_none());
    assert!(reopened.settings.runtime.clients[0].compatibility.is_none());
    assert!(home["clients"][0].get("cli_version").is_none());
    assert!(home["clients"][0].get("compatibility").is_none());
    assert_eq!(fs::read(&path)?, legacy);
    Ok(())
}

#[test]
fn failed_connection_keeps_existing_clients_tasks_and_limits() -> Result<()> {
    let (p, mut host) = fixture()?;
    let saved = fs::read(p.root.path().join("settings.json"))?;
    let task = host.store.task(p.task.id)?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: Some(p.root.path().join("missing")),
        workspace: None,
        max_percent: 50.,
        limits: BTreeMap::new(),
    })?;
    let failed = connection_result(&mut host)?;
    assert_eq!(failed["connection_checks"][0]["stage"], "failed");
    assert_eq!(
        failed["connection_checks"][0]["failed_stage"],
        "finding_executable"
    );
    assert!(failed["connection_checks"][0]["error"]
        .as_str()
        .unwrap()
        .contains("missing or not executable"));
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
    assert_eq!(host.store.task(p.task.id)?.workspace, task.workspace);
    let client = host.settings.runtime.clients[0].clone();
    fs::write(client.executable.parent().unwrap().join("mode"), "apikey")?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 50.,
        limits: BTreeMap::new(),
    })?;
    let failed = connection_result(&mut host)?;
    assert_eq!(
        failed["connection_checks"][0]["failed_stage"],
        "checking_login"
    );
    assert_connection_update_preserves_settings(
        &saved,
        &fs::read(p.root.path().join("settings.json"))?,
        0,
    )?;
    let client = &host.settings.runtime.clients[0];
    assert!(client.compatibility.is_none());
    assert!(client.connection_error.is_some());
    Ok(())
}

#[test]
fn each_provider_keeps_its_own_last_check() -> Result<()> {
    let (p, mut host) = fixture()?;
    let begin = |host: &mut AppHost, provider, executable| {
        host.dispatch(Request::BeginConnection {
            account: None,
            provider,
            executable,
            workspace: None,
            max_percent: 50.,
            limits: BTreeMap::new(),
        })
    };
    // The second request waits behind the first and already replaces its own row.
    begin(
        &mut host,
        Provider::Claude,
        Some(p.root.path().join("missing-claude")),
    )?;
    let queued = begin(
        &mut host,
        Provider::Codex,
        Some(p.root.path().join("missing-codex")),
    )?;
    assert_eq!(
        connection_check(&queued, "codex")["stage"],
        "finding_executable"
    );
    let both = until(&mut host, |host, _| !host.connection.busy())?;
    assert_eq!(both["connection_checks"].as_array().map(Vec::len), Some(2));
    for (provider, path) in [("claude", "missing-claude"), ("codex", "missing-codex")] {
        let failed = connection_check(&both, provider);
        assert_eq!(failed["stage"], "failed", "{both}");
        assert!(failed["error"].as_str().unwrap().contains(path), "{failed}");
    }
    // Success clears only its own provider's failure.
    begin(&mut host, Provider::Codex, None)?;
    let after = until(&mut host, |host, _| !host.connection.busy())?;
    assert_eq!(
        connection_check(&after, "codex")["stage"],
        "connected",
        "{after}"
    );
    assert_eq!(
        connection_check(&after, "claude"),
        connection_check(&both, "claude")
    );
    Ok(())
}

#[test]
fn legacy_cli_settings_migrate_without_deleting_active_executable_or_task() -> Result<()> {
    let (p, mut host) = fixture()?;
    let original = host.settings.runtime.clients[0].clone();
    let installed = p.root.path().join("cli/old/release/codex");
    fs::create_dir_all(installed.parent().unwrap())?;
    fs::copy(&original.executable, &installed)?;
    let settings_path = p.root.path().join("settings.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&settings_path)?)?;
    saved["runtime"]["clients"][0]["executable"] = json!(installed);
    saved["previous_clients"] = json!([original]);
    saved.as_object_mut().unwrap().remove("chat_execution");
    saved["task_execution"] = json!({"inherit_cli_extensions":true});
    saved["runtime"]["policy"]
        .as_object_mut()
        .unwrap()
        .remove("account_credits");
    fs::write(&settings_path, serde_json::to_vec(&saved)?)?;
    fs::write(p.root.path().join("cli/releases.json"), "[]")?;
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let reopened = AppHost::open(p.root.path())?;
    assert_eq!(reopened.settings.runtime.clients[0].executable, installed);
    assert!(installed.is_file());
    assert_eq!(
        reopened.store.task(p.task.id)?.workspace,
        p.workspace.canonicalize()?
    );
    let migrated: Value = serde_json::from_slice(&fs::read(settings_path)?)?;
    assert!(migrated.get("previous_clients").is_none());
    assert!(!reopened.settings.task_execution.inherit_cli_extensions);
    assert!(
        reopened
            .store
            .task_settings(p.task.id)?
            .inherit_cli_extensions
    );

    assert!(!p.root.path().join("cli/releases.json").exists());
    for op in [
        "cli_updates",
        "prepare_cli_login",
        "check_cli_updates",
        "install_cli_update",
        "apply_cli_update",
        "rollback_cli_update",
        "cancel_cli_update",
        "discard_cli_update",
    ] {
        assert!(serde_json::from_value::<Request>(json!({
            "op":op, "provider":"codex", "version":"0.159.2", "force":true
        }))
        .is_err());
    }
    Ok(())
}

#[test]
fn legacy_cleanup_cannot_block_saved_connections_or_traverse_a_relocated_cache() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for relocated in [false, true] {
        let (p, mut host) = fixture()?;
        let client = host.settings.runtime.clients[0].clone();
        let task = serde_json::to_value(host.store.task(p.task.id)?)?;
        host.dispatch(Request::Shutdown {})?;
        drop(host);
        let external = tempfile::tempdir()?;
        let root = p.root.path().join("cli");
        if relocated {
            std::os::unix::fs::symlink(external.path(), &root)?;
        } else {
            fs::create_dir(&root)?;
        }
        let unused = root.join("codex-unused");
        fs::create_dir(&unused)?;
        fs::write(unused.join(".app-cli-owned"), b"App CLI installation v1\n")?;
        fs::write(unused.join("codex"), b"retired distribution")?;
        fs::write(root.join("releases.json"), b"[]")?;
        let settings_path = p.root.path().join("settings.json");
        let mut saved: Value = serde_json::from_slice(&fs::read(&settings_path)?)?;
        saved["previous_clients"] = json!([client]);
        fs::write(&settings_path, serde_json::to_vec(&saved)?)?;
        if !relocated {
            fs::set_permissions(&unused, fs::Permissions::from_mode(0o500))?;
        }
        let reopened = AppHost::open(p.root.path());
        // Restore permissions before assertions so fixture cleanup always works.
        fs::set_permissions(&unused, fs::Permissions::from_mode(0o700))?;
        let reopened = reopened?;
        assert_eq!(
            reopened.settings.runtime.clients[0].executable,
            client.executable
        );
        assert_eq!(serde_json::to_value(reopened.store.task(p.task.id)?)?, task);
        assert!(unused.join("codex").is_file());
        assert!(root.join("releases.json").is_file());
        let migrated: Value = serde_json::from_slice(&fs::read(settings_path)?)?;
        assert!(migrated.get("previous_clients").is_none());
    }
    Ok(())
}

#[test]
fn polls_omit_only_unchanged_reports_and_still_reject_stale_views() -> Result<()> {
    let (p, mut host) = fixture()?;
    let opened = host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    let session = opened["control"]["session"].as_str().unwrap().to_owned();
    let revision = opened["report_revision"].as_i64().unwrap();
    {
        let response = host.dispatch(Request::Poll {
            task_id: p.task.id,
            session: session.clone(),
            since_revision: None,
            report_revision: Some(revision),
        })?;
        assert!(response["report"].is_null());
        assert_eq!(response["report_revision"], revision);
        assert!(response["control"].is_object());
    }
    let writer = rusqlite::Connection::open(&p.db)?;
    writer.execute(
        "UPDATE tasks SET request='updated request' WHERE id=?1",
        [p.task.id],
    )?;
    let changed = host.dispatch(Request::Poll {
        task_id: p.task.id,
        session: session.clone(),
        since_revision: None,
        report_revision: Some(revision),
    })?;
    assert_eq!(changed["report"]["task"]["request"], "updated request");
    assert_ne!(changed["report_revision"], revision);
    assert!(host
        .dispatch(Request::Poll {
            task_id: p.task.id,
            session: "stale view".into(),
            since_revision: None,
            report_revision: changed["report_revision"].as_i64()
        })
        .is_err());
    // Clients without a revision keep the complete existing response contract.
    let legacy = host.dispatch(Request::Poll {
        task_id: p.task.id,
        session,
        since_revision: None,
        report_revision: None,
    })?;
    assert_eq!(legacy["report"], changed["report"]);
    Ok(())
}

#[test]
fn folderless_requests_return_chats_and_hide_internal_projects_without_rewriting_history(
) -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    let old_folder = host.directory.join("role-recommendations");
    fs::create_dir_all(&old_folder)?;
    fs::write(old_folder.join("preserved.txt"), "history")?;
    let legacy = host
        .store
        .create_task("Legacy recommendation result", &old_folder)?;
    host.settings
        .projects
        .extend([old_folder.clone(), host.directory.join("discovery")]);
    host.settings.project_preferences.insert(
        old_folder.clone(),
        ProjectPreferences {
            display_name: Some("Legacy".into()),
            hidden: false,
            who: None,
        },
    );
    let saved = host.store.task(legacy.id)?;
    let request = Request::NewTask {
        project: None,
        base: String::new(),
        who: Who::Team {
            id: host.store.default_crew()?.reference.id,
        },
        request: "Start a chat".into(),
        attachments: vec![],
    };
    let pending = host.dispatch(request)?;
    let operation_id = pending["operation_id"].as_str().unwrap();
    let finished = host.finish_creation(operation_id, true)?;
    assert_eq!(finished["state"], "ready");
    let result = &finished["result"];
    assert!(result["git_start"].is_null());
    let id = result["task_id"].as_i64().unwrap();
    let task = host.store.task(id)?;
    assert!(task.workspace.starts_with(host.directory.join("chats")));
    wait(&host, |s| s.waiting_until.is_some())?;
    let home = host.home(None)?;
    assert!(home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == id));
    assert!(home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == legacy.id));
    assert!(home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == id && t["no_folder"] == true && t["alone"].is_null()));
    assert!(home["projects"]
        .as_array()
        .unwrap()
        .iter()
        .all(|path| !host.internal_workspace(Path::new(path.as_str().unwrap()))));
    assert!(home["project_preferences"]
        .get(old_folder.to_str().unwrap())
        .is_none());
    assert!(home["next_before"].is_null());
    assert_eq!(host.store.task(legacy.id)?.request, saved.request);
    assert_eq!(host.store.task(legacy.id)?.workspace, saved.workspace);
    assert_eq!(
        fs::read_to_string(old_folder.join("preserved.txt"))?,
        "history"
    );
    // The removed operations cannot be dispatched, including for legacy tasks.
    for op in [
        "recommend_roles",
        "role_recommendations",
        "apply_role_recommendation",
    ] {
        assert!(serde_json::from_value::<Request>(json!({"op":op,"task_id":legacy.id})).is_err());
    }
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let host = AppHost::open(p.root.path())?;
    assert!(host.home(None)?["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == id));
    assert_eq!(host.store.task(id)?.workspace, task.workspace);
    Ok(())
}

#[test]
fn no_cap_uses_100_without_changing_saved_limits() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    let ceilings = host.settings.runtime.policy.models[0]
        .limits
        .iter()
        .map(|limit| (limit.window.clone(), 100.0))
        .collect();
    host.dispatch(Request::SetLimits {
        provider: Provider::Codex,
        account: None,
        limits: ceilings,
    })?;
    response(
        &p,
        &host,
        flow::Action::Ask {
            question: "Above saved cap".into(),
        },
    )?;
    fs::write(p.root.path().join("codex/native-quota"), "95")?;
    run(&mut host)?;
    let done = wait(&host, |s| {
        !s.running && s.question.as_deref() == Some("Above saved cap")
    })?;
    assert!(done.limit_question.is_none());
    assert_eq!(
        host.settings.runtime.policy.models[0].limits[0].max_percent,
        100.0
    );

    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let host = AppHost::open(p.root.path())?;
    assert_eq!(
        host.settings.runtime.policy.models[0].limits[0].max_percent,
        100.0
    );

    Ok(())
}

#[test]
fn reconnection_reports_new_models_without_granting_permissions() -> Result<()> {
    let (p, mut host) = fixture()?;
    let policy = serde_json::to_value(&host.settings.runtime.policy)?;
    let catalog = serde_json::to_value(&host.settings.runtime.catalog)?;
    p.mode(FixtureProvider::Codex, "new-models")?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    let done = connection_result(&mut host)?;
    assert_eq!(done["connection_checks"][0]["stage"], "connected");
    assert_eq!(
        serde_json::to_value(host.connection.snapshot().unwrap().model_catalog.unwrap())?
            ["excluded"],
        json!([
            {"model":"new-model", "reason":"not_enabled_by_policy"}
        ])
    );
    assert_eq!(serde_json::to_value(&host.settings.runtime.policy)?, policy);
    assert_eq!(
        serde_json::to_value(&host.settings.runtime.catalog)?,
        catalog
    );
    p.mode(FixtureProvider::Codex, "new-only-models")?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    let failed = connection_result(&mut host)?;
    assert_eq!(failed["connection_checks"][0]["stage"], "failed");
    assert_eq!(
        serde_json::to_value(host.connection.snapshot().unwrap().model_catalog)?,
        host.home(None)?["clients"][0]["model_catalog"]
    );
    assert_eq!(serde_json::to_value(&host.settings.runtime.policy)?, policy);
    assert_eq!(
        serde_json::to_value(&host.settings.runtime.catalog)?,
        catalog
    );
    assert!(!host.settings.runtime.clients[0]
        .executable
        .parent()
        .unwrap()
        .join("turn-requests")
        .exists());
    Ok(())
}

fn synchronous_catalog_replies() -> Result<BTreeMap<String, Value>> {
    let (p, mut host) = fixture()?;
    let mut replies = BTreeMap::new();
    let saved = fs::read(p.root.path().join("settings.json"))?;
    p.mode(FixtureProvider::Codex, "all-invalid-models")?;
    let error = host
        .dispatch(Request::Connect {
            client: host.settings.runtime.clients[0].clone(),
            workspace: Some(p.workspace.clone()),
            max_percent: 90.,
            limits: BTreeMap::new(),
        })
        .unwrap_err();
    let rejected = crate::bridge::failure_response(&error);
    assert_eq!(rejected["ok"], false);
    assert!(rejected.get("model_catalog").is_none());
    let catalog_error = error
        .downcast_ref::<app_core::providers::CompatibilityError>()
        .unwrap();
    assert!(catalog_error.model_catalog.observed);
    assert_eq!(
        serde_json::to_value(&catalog_error.model_catalog.excluded)?,
        json!([{"model":"bad-model", "reason":"invalid_metadata"}])
    );
    assert_eq!(rejected["error"], format!("{error:#}"));
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
    replies.insert("sync_catalog_invalid".into(), rejected);
    assert!(!host.settings.runtime.clients[0]
        .executable
        .parent()
        .unwrap()
        .join("turn-requests")
        .exists());
    Ok(replies)
}

#[test]
fn invalid_connection_catalog_preserves_saved_settings() -> Result<()> {
    synchronous_catalog_replies()?;
    Ok(())
}

// A usage read for the screen returns at once, runs once per account, and
// changes no settings; Home lists the account until the read ends.
#[test]
fn usage_refresh_reads_in_the_background_without_changing_settings() -> Result<()> {
    let (p, mut host) = fixture()?;
    let settings = p.root.path().join("settings.json");
    let saved = fs::read(&settings)?;
    let client = host.settings.runtime.clients[0].clone();
    let account = client
        .account
        .clone()
        .context("the fixture client has an account")?;
    let provider = client.provider.identity().0.to_string();
    assert!(host
        .dispatch(Request::RefreshUsage {
            provider: provider.clone(),
            account: "someone-else".into(),
        })
        .is_err());
    // Hold the fixture reply so even a fast read is still pending when
    // Home takes its snapshot and the second press reaches the host.
    let root = p.root.path().join("codex");
    let reads = root.join("quota-reads");
    let before = fs::read_to_string(&reads)?.lines().count();
    p.mode(FixtureProvider::Codex, "cancel-before-submit")?;
    let request = || Request::RefreshUsage {
        provider: provider.clone(),
        account: account.clone(),
    };
    let home = host.dispatch(request())?;
    let again = host.dispatch(request());
    fs::write(root.join("quota-release"), "")?;
    let expected = json!([{"provider": provider, "account": account}]);
    assert_eq!(home["usage_refreshing"], expected);
    assert_eq!(again?["usage_refreshing"], expected);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !host.usage_refresh.running().is_empty() {
        ensure!(Instant::now() < deadline, "The usage read did not finish");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(fs::read_to_string(reads)?.lines().count(), before + 1);
    let after = host.dispatch(Request::Home { before: None })?;
    assert_eq!(after["usage_refreshing"], json!([]));
    assert!(after["usage"].as_array().is_some_and(|u| !u.is_empty()));
    assert_eq!(fs::read(&settings)?, saved);
    Ok(())
}

#[test]
fn existing_accounts_get_email_from_their_existing_usage_read() -> Result<()> {
    for provider in [FixtureProvider::Codex, FixtureProvider::Claude] {
        let (p, mut host) = fixture()?;
        if provider == FixtureProvider::Claude {
            let fixture = p.fixture(provider)?;
            host.connect(
                Client::new(Provider::Claude, fixture.executable),
                Some(&p.workspace),
                90.,
                &BTreeMap::new(),
            )?;
        }
        let mut next = host.settings.clone();
        let client = next.runtime.clients.last_mut().unwrap();
        let expected = client
            .account_email
            .take()
            .context("fixture reports its email")?;
        let account = client.account.clone().unwrap();
        let usage_provider = client.provider.identity().0.to_owned();
        client.label = Some("My account".into());
        host.save_settings(&next)?;
        host.replace_settings(next)?;
        host.dispatch(Request::RefreshUsage {
            provider: usage_provider,
            account,
        })?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while !host.usage_refresh.running().is_empty() {
            ensure!(Instant::now() < deadline, "The usage read did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        let home = host.dispatch(Request::Home { before: None })?;
        let updated = home["clients"].as_array().unwrap().last().unwrap();
        assert_eq!(updated["account_email"], expected);
        assert_eq!(updated["label"], "My account");
        let saved: Value = serde_json::from_slice(&fs::read(p.root.path().join("settings.json"))?)?;
        assert_eq!(
            saved["runtime"]["clients"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["account_email"],
            expected
        );
    }
    Ok(())
}

#[test]
fn claude_email_survives_usage_failure_and_timeout_without_delaying_shutdown() -> Result<()> {
    for timeout in [false, true] {
        let (p, mut host) = fixture()?;
        let fixture = p.fixture(FixtureProvider::Claude)?;
        host.connect(
            Client::new(Provider::Claude, fixture.executable),
            Some(&p.workspace),
            90.,
            &BTreeMap::new(),
        )?;
        let mut next = host.settings.clone();
        let client = next.runtime.clients.last_mut().unwrap();
        let expected = client.account_email.take().context("fixture email")?;
        let account = client.account.clone().unwrap();
        client.label = Some("My Claude account".into());
        host.save_settings(&next)?;
        host.replace_settings(next)?;
        let peer = p.root.path().join("claude");
        fs::write(peer.join("trace-metadata"), "")?;
        p.mode(
            FixtureProvider::Claude,
            if timeout {
                "usage-timeout"
            } else {
                "usage-error"
            },
        )?;
        let before = serde_json::to_value(host.store.usage_windows()?)?;
        if timeout {
            // The shorter deadlines persist for the rest of this test process.
            app_core::shorten_deadlines();
        }
        host.dispatch(Request::RefreshUsage {
            provider: "anthropic".into(),
            account: account.clone(),
        })?;
        if !timeout {
            // A newer failed check arrives before the queued email is drained.
            let mut newer = host.settings.clone();
            newer
                .runtime
                .clients
                .last_mut()
                .unwrap()
                .reject_connection(&anyhow::anyhow!("Delayed metadata check failed"))?;
            host.save_settings(&newer)?;
            host.replace_settings(newer)?;
        }
        let reader = host.usage_refresh.clone();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let home = host.dispatch(Request::Home { before: None })?;
            if home["clients"].as_array().unwrap().last().unwrap()["account_email"] == expected {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "Verified Claude email was not published"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let settings = p.root.path().join("settings.json");
        let saved = fs::read(&settings)?;
        let values: Value = serde_json::from_slice(&saved)?;
        let updated = values["runtime"]["clients"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(updated["account_email"], expected);
        assert_eq!(updated["label"], "My Claude account");
        if !timeout {
            assert_eq!(updated["connection_error"], "Delayed metadata check failed");
            assert!(updated["compatibility"].is_null());
        }
        if timeout {
            assert!(
                !reader.running().is_empty(),
                "Email must arrive before usage completes"
            );
            let (closed, completion) = std::sync::mpsc::channel();
            let closer = std::thread::spawn(move || {
                let result = host.dispatch(Request::Shutdown {}).map(|_| ());
                drop(host);
                closed.send(result).unwrap();
            });
            let result = completion.recv_timeout(Duration::from_secs(5));
            if result.is_err() {
                fs::write(peer.join("usage-release"), "")?;
            }
            closer.join().unwrap();
            result.context("Shutdown waited for the Claude usage response")??;
            assert!(!reader.running().is_empty());
        }
        let deadline = Instant::now() + Duration::from_secs(90);
        while !reader.running().is_empty() {
            ensure!(Instant::now() < deadline, "Claude usage did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        let failures = serde_json::to_value(reader.failures())?;
        assert_eq!(failures.as_array().unwrap().len(), 1);
        if timeout {
            assert!(failures[0]["reason"]
                .as_str()
                .unwrap()
                .contains("stopped responding while reading usage"));
        }
        assert_eq!(
            fs::read(&settings)?,
            saved,
            "A failed usage read must not overwrite settings"
        );
        let store = app_core::Store::open(&p.db)?;
        assert_eq!(serde_json::to_value(store.usage_windows()?)?, before);
        assert_eq!(fs::read_to_string(peer.join("processes"))?, "process\n");
        assert_eq!(
            fs::read_to_string(peer.join("requests"))?,
            "initialize\nget_usage\n"
        );
    }
    Ok(())
}

#[test]
fn home_connections_supply_the_ordered_provider_presentation_contract() -> Result<()> {
    let p = Project::try_new()?;
    let mut host = AppHost::open(p.root.path())?;
    let home = host.dispatch(Request::Home { before: None })?;
    let rows = home["connections"].as_array().unwrap();
    assert_eq!(rows.len(), Provider::ALL.len());
    let mut usage_ids = std::collections::BTreeSet::new();
    let mut menu_positions = std::collections::BTreeSet::new();
    for (row, provider) in rows.iter().zip(Provider::ALL) {
        let properties = provider.properties();
        let usage = provider.identity().0;
        assert!(usage_ids.insert(usage));
        assert!(menu_positions.insert(properties.model_menu_order));
        assert_eq!(row["provider"], json!(provider));
        assert_eq!(row["usage_provider"], usage);
        assert_eq!(row["display_name"], properties.display_name);
        assert_eq!(row["cli_name"], properties.cli_name);
        assert_eq!(row["brand_key"], properties.brand_key);
        assert_eq!(row["model_menu_order"], properties.model_menu_order);
        assert_eq!(row["multiple_accounts"], properties.multiple_accounts);
        assert!(row.get("credits_tooltip").is_none());
        assert!(row["executable"].is_null());
        assert!(row["cli"]["installing"].is_null());
        assert_eq!(
            row["inheritance"],
            json!(provider.inheritance(host.settings.task_execution.inherit_cli_extensions))
        );
    }
    assert!(host.settings.runtime.clients.is_empty());
    Ok(())
}

#[test]
fn startup_errors_name_the_saved_file_and_allow_retry_after_restoration() -> Result<()> {
    for name in ["settings.json", "tasks.sqlite"] {
        let root = tempfile::tempdir()?;
        drop(AppHost::open(root.path())?);
        let file = root.path().join(name);
        let backup = fs::read(&file)?;
        let damaged = b"{ damaged QA data";
        fs::write(&file, damaged)?;
        let error = match AppHost::open(root.path()) {
            Ok(_) => anyhow::bail!("damaged file unexpectedly opened"),
            Err(error) => format!("{error:#}"),
        };
        assert!(error.contains(file.to_str().unwrap()), "{error}");
        assert_eq!(fs::read(&file)?, damaged);
        fs::write(&file, backup)?;
        drop(AppHost::open(root.path())?);
    }
    Ok(())
}

#[test]
fn settings_from_a_newer_build_ask_for_that_build_and_stay_unchanged() -> Result<()> {
    let newer_version = json!({ "version": 2 });
    let mut newer_field = serde_json::to_value(Settings::default())?;
    newer_field["future_setting"] = json!(true);
    for (saved, saved_version) in [(newer_version, 2), (newer_field, 1)] {
        let root = tempfile::tempdir()?;
        let file = root.path().join("settings.json");
        let bytes = serde_json::to_vec(&saved)?;
        fs::write(&file, &bytes)?;
        let reply = startup_failure(root.path())?;
        let error = reply["error"].as_str().unwrap_or_default();
        assert!(
            error.ends_with("A newer version of Bremen saved these app settings. Install that version or a later one to open them."),
            "{error}"
        );
        assert_eq!(
            reply["startup"],
            json!({ "kind": "newer_settings", "path": file, "saved_version": saved_version, "supported_version": 1 })
        );
        assert_eq!(fs::read(&file)?, bytes);
    }
    Ok(())
}

#[test]
fn a_saved_connection_failure_loads_and_is_not_saved_again() -> Result<()> {
    // Builds before this one saved the kind; an older build refuses it.
    let root = tempfile::tempdir()?;
    let mut client = Client::new(Provider::Codex, "/fixture/codex".into());
    client.connection_error = Some("signed out".into());
    let mut saved = serde_json::to_value(Settings::default())?;
    saved["runtime"]["clients"] = json!([client]);
    saved["runtime"]["clients"][0]["connection_failure"] =
        json!({"kind": "signed_out", "command": "codex login", "future": true});
    let file = root.path().join("settings.json");
    fs::write(&file, serde_json::to_vec(&saved)?)?;
    let mut host = AppHost::open(root.path())?;
    let loaded = &host.settings.runtime.clients[0];
    assert_eq!(loaded.connection_error.as_deref(), Some("signed out"));
    assert!(loaded.connection_failure.is_none());
    // A failed check's kind reaches Home but never the file.
    let mut next = host.settings.clone();
    next.runtime.clients[0].reject_connection(&anyhow::anyhow!("check failed"))?;
    host.save_settings(&next)?;
    host.replace_settings(next)?;
    assert_eq!(
        host.home(None)?["clients"][0]["connection_failure"]["kind"],
        "check_failed"
    );
    let written: Value = serde_json::from_slice(&fs::read(&file)?)?;
    assert!(written["runtime"]["clients"][0]["connection_error"].is_string());
    assert!(written["runtime"]["clients"][0]
        .get("connection_failure")
        .is_none());
    Ok(())
}

/// The failure reply a startup Open would send for the data in `directory`.
fn startup_failure(directory: &std::path::Path) -> Result<Value> {
    match crate::startup::try_open(directory) {
        Ok(_) => anyhow::bail!("the store unexpectedly opened"),
        Err(failure) => Ok(crate::bridge::failure_response(&failure.into())),
    }
}

fn damage(database: &std::path::Path) -> Result<()> {
    let mut bytes = fs::read(database)?;
    bytes[..16].copy_from_slice(b"not a database!!");
    fs::write(database, &bytes)?;
    Ok(())
}

#[test]
fn a_damaged_task_database_names_the_file_to_move_aside() -> Result<()> {
    let root = tempfile::tempdir()?;
    drop(AppHost::open(root.path())?);
    let database = root.path().join("tasks.sqlite");
    damage(&database)?;
    let reply = startup_failure(root.path())?;
    let error = reply["error"].as_str().unwrap_or_default();
    assert!(
        error.starts_with(&format!(
            "The task database at {} is damaged, so Bremen can't open it.",
            database.display()
        )),
        "{error}"
    );
    assert!(
        error.contains("tasks.sqlite-shm, tasks.git-hooks, tasks.sqlite.gemini and attachments."),
        "{error}"
    );
    assert!(
        error.ends_with("SQLite reported: file is not a database."),
        "{error}"
    );
    assert_eq!(
        reply["startup"],
        json!({ "kind": "damaged_store", "path": database, "files": ["tasks.sqlite"] })
    );
    // Other failures keep their own text, and only Open replies carry a kind.
    let other = crate::startup::StartupFailure::new(anyhow::anyhow!("busy"), root.path());
    let other = crate::bridge::failure_response(&other.into());
    assert_eq!(
        (&other["error"], &other["startup"]),
        (&json!("busy"), &json!({ "kind": "other" }))
    );
    let request = crate::bridge::failure_response(&anyhow::anyhow!("busy"));
    assert!(request["startup"].is_null());
    Ok(())
}

#[test]
fn a_task_store_from_a_newer_build_names_both_schemas() -> Result<()> {
    let root = tempfile::tempdir()?;
    drop(AppHost::open(root.path())?);
    let database = root.path().join("tasks.sqlite");
    rusqlite::Connection::open(&database)?.pragma_update(None, "user_version", 99)?;
    let reply = startup_failure(root.path())?;
    assert!(
        reply["error"]
            .as_str()
            .unwrap_or_default()
            .ends_with("A newer version of Bremen saved this task store. Install that version or a later one to open it."),
        "{reply}"
    );
    let startup = &reply["startup"];
    assert_eq!(
        (&startup["kind"], &startup["path"], &startup["saved_schema"]),
        (&json!("newer_store"), &json!(database), &json!(99))
    );
    assert!(startup["supported_schema"].as_i64().is_some_and(|v| v < 99));
    Ok(())
}

#[test]
fn starting_empty_rechecks_a_replaced_or_repaired_database() -> Result<()> {
    let root = tempfile::tempdir()?;
    let database = root.path().join("tasks.sqlite");
    drop(AppHost::open(root.path())?);
    let healthy = fs::read(&database)?;
    for replace in [true, false] {
        damage(&database)?;
        assert!(crate::startup::open(root.path()).is_err());
        if replace {
            let replacement = root.path().join("replacement");
            fs::write(&replacement, &healthy)?;
            fs::rename(replacement, &database)?;
        } else {
            fs::write(&database, &healthy)?;
        }
        assert!(crate::startup::start_empty(root.path()).is_err());
        assert_eq!(fs::read(&database)?, healthy);
        drop(crate::startup::open(root.path())?);
    }
    Ok(())
}

#[test]
fn starting_empty_moves_a_failed_store_and_its_attachments_aside() -> Result<()> {
    let root = tempfile::tempdir()?;
    drop(AppHost::open(root.path())?);
    let attachment = root.path().join("attachments/saved");
    fs::create_dir_all(root.path().join("attachments"))?;
    fs::write(&attachment, b"picture")?;
    let hooks = root.path().join("tasks.git-hooks/1");
    fs::create_dir_all(&hooks)?;
    // A store that opens stays in place.
    assert!(crate::startup::open(root.path()).is_ok());
    assert!(crate::startup::start_empty(root.path()).is_err());
    let database = root.path().join("tasks.sqlite");
    damage(&database)?;
    let saved = fs::read(&database)?;
    assert!(crate::startup::open(root.path()).is_err());
    // Another app instance holding the store stops the move.
    let claim = AppHost::claim(&root.path().canonicalize()?)?;
    assert!(crate::startup::start_empty(root.path()).is_err());
    drop(claim);
    assert_eq!(fs::read(&database)?, saved);
    let journal = root.path().join("tasks.sqlite-journal");
    fs::write(&journal, b"rollback journal")?;
    assert!(crate::startup::start_empty(root.path()).is_err());
    assert_eq!(fs::read(&database)?, saved);
    assert_eq!(fs::read(&journal)?, b"rollback journal");
    fs::rename(&journal, root.path().join("saved-journal"))?;
    assert!(crate::startup::open(root.path()).is_err());
    let moved = crate::startup::start_empty(root.path())?;
    assert_eq!(fs::read(moved.join("tasks.sqlite"))?, saved);
    assert_eq!(fs::read(moved.join("attachments/saved"))?, b"picture");
    assert!(!attachment.try_exists()?);
    // New tasks reuse task numbers, so the moved tasks' hook state goes too.
    assert!(moved.join("tasks.git-hooks/1").is_dir() && !hooks.try_exists()?);
    // The move happens once; the next Open starts empty with saved settings.
    assert!(crate::startup::start_empty(root.path()).is_err());
    let (_host, home) = crate::startup::open(root.path())?;
    assert_eq!(home["tasks"], json!([]));
    Ok(())
}

enum ProjectEdit {
    RenameProject {
        project: PathBuf,
        name: Option<String>,
    },
    SetProjectHidden {
        project: PathBuf,
        hidden: bool,
    },
}
fn project_edit_test(host: &mut AppHost, edit: ProjectEdit) -> Result<Value> {
    match edit {
        ProjectEdit::RenameProject { project, name } => {
            let name = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
            ensure!(
                name.as_ref().is_none_or(|n| n.len() <= 256),
                "Enter a project name within 256 bytes"
            );
            host.update_project_preferences(&project, |p| p.display_name = name)?;
        }
        ProjectEdit::SetProjectHidden { project, hidden } => {
            host.update_project_preferences(&project, |p| p.hidden = hidden)?
        }
    }
    host.home(None)
}

#[test]
fn home_cursor_exists_only_when_an_older_visible_task_or_chat_remains() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let project = root.path().join("project");
    fs::create_dir(&project)?;
    assert!(host.home(None)?["next_before"].is_null());
    for n in 0..51 {
        host.store.create_task(&format!("Task {n}"), &project)?;
        let first = host.home(None)?;
        assert_eq!(first["tasks"].as_array().unwrap().len(), (n + 1).min(50));
        assert_eq!(first["next_before"].is_null(), n < 50);
    }
    let first = host.home(None)?;
    let cursor = first["next_before"].as_i64().unwrap();
    let second = host.home(Some(cursor))?;
    assert_eq!(second["tasks"].as_array().unwrap().len(), 1);
    assert!(second["next_before"].is_null());
    let older = second["tasks"][0]["id"].as_i64().unwrap();
    host.store.trash_task(older)?;
    assert!(host.home(None)?["next_before"].is_null());
    host.store.restore_task(older)?;
    host.store.set_task_archived(older, true)?;
    assert!(host.home(None)?["next_before"].is_null());
    host.store.set_task_archived(older, false)?;
    // A task where one role works alone stays in the same page and order.
    let db = rusqlite::Connection::open(root.path().join("tasks.sqlite"))?;
    db.execute("INSERT INTO task_details(task_id,chat) VALUES(?1,1) ON CONFLICT(task_id) DO UPDATE SET chat=1", [cursor])?;
    let mixed = host.home(None)?;
    assert_eq!(mixed["tasks"].as_array().unwrap().len(), 50);
    assert_eq!(mixed["tasks"][49]["id"], cursor);
    assert_eq!(mixed["next_before"], cursor);
    Ok(())
}

#[test]
fn legacy_credit_settings_are_ignored_without_a_database_migration() -> Result<()> {
    let (p, mut host) = fixture()?;
    let task = serde_json::to_value(host.store.task(p.task.id)?)?;
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let path = p.root.path().join("settings.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let account = saved["runtime"]["clients"][0]["account"]
        .as_str()
        .unwrap()
        .to_owned();
    saved["runtime"]["policy"]["account_credits"] = json!({"codex":{account.clone():true}});
    for key in [
        "allow_codex_credits",
        "allow_claude_credits",
        "allow_antigravity_credits",
    ] {
        saved["runtime"]["policy"][key] = json!(true);
    }
    let legacy = serde_json::to_vec(&saved)?;
    fs::write(&path, &legacy)?;
    let mut host = AppHost::open(p.root.path())?;
    assert_eq!(fs::read(&path)?, legacy);
    assert_eq!(serde_json::to_value(host.store.task(p.task.id)?)?, task);
    let native = host.home(None)?;
    assert!(native["policy"].get("account_credits").is_none());
    assert!(native["connections"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row.get("credits_tooltip").is_none()));
    assert!(serde_json::from_value::<Request>(
        json!({"op":"set_account_credits","provider":"codex","account":account,"allowed":true})
    )
    .is_err());
    host.save_settings(&host.settings)?;
    let current: Value = serde_json::from_slice(&fs::read(&path)?)?;
    for key in [
        "account_credits",
        "allow_codex_credits",
        "allow_claude_credits",
        "allow_antigravity_credits",
    ] {
        assert!(current["runtime"]["policy"].get(key).is_none(), "{key}");
        saved["runtime"]["policy"]
            .as_object_mut()
            .unwrap()
            .remove(key);
    }
    assert_eq!(current, saved);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn notification_switches_are_saved_and_survive_reopen() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let chosen = json!({"response_needed":"sound","completed":"off","failed":"off"});
    let request: Request =
        serde_json::from_value(json!({"op":"set_notifications","notifications": chosen}))?;
    let home = host.dispatch(request)?;
    assert_eq!(home["notifications"], chosen);
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let host = AppHost::open(root.path())?;
    assert_eq!(host.home(None)?["notifications"], chosen);
    // An unknown kind is refused instead of saving part of the choice.
    assert!(serde_json::from_value::<Request>(json!({
        "op":"set_notifications",
        "notifications": {"response_needed":"sound","completed":"off","failed":"off","limit":"off"},
    }))
    .is_err());
    Ok(())
}

#[test]
fn screen_retired_requests_are_rejected_with_complete_payloads() {
    for value in [
        json!({"op":"begin_account_login","provider":"codex","label":"Work","executable":null,"profile":null}),
        json!({"op":"rename_account","provider":"codex","account":"saved","profile":null,"label":"Work"}),
        json!({"op":"apply_role_recommendations","roles":[1]}),
        json!({"op":"verify_cli_connection","provider":"codex","account":"saved"}),
    ] {
        assert!(
            serde_json::from_value::<Request>(value.clone()).is_err(),
            "{value}"
        );
    }
}

#[test]
fn retired_antigravity_settings_and_task_history_open_without_the_cli() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace)?;
    let model = ModelId {
        provider: "google".into(),
        account: "old-account".into(),
        product: "antigravity-cli".into(),
        model: "gemini-3.8-flash-medium".into(),
    };
    let capability = app_core::ModelCapabilities {
        model: model.clone(),
        effort: EffortSupport::ModelDefined,
        default_effort: Some(Effort::ModelDefined),
        unavailable_efforts: vec![],
        speeds: vec![Speed::Standard],
        unavailable_speeds: vec![],
    };
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = lead.definition;
    definition.model = Some(model.clone());
    definition.effort = Some(Effort::ModelDefined);
    // Even a previously automatic assignment must not be replaced on startup.
    let lead = host.store.update_role_recommendation(
        lead.reference,
        definition,
        std::slice::from_ref(&capability),
    )?;
    host.store.set_account_labels(&[AccountLabel {
        provider: model.provider.clone(),
        account: model.account.clone(),
        product: model.product.clone(),
        label: "Old account label".into(),
    }])?;
    let task = host
        .store
        .create_task("Historical Antigravity task", &workspace)?;
    let crew = host.store.crew_revision(task.crew.unwrap())?;
    let request = flow::ModelRequest::configured(
        &crew,
        crew.config.orchestrator.as_deref().unwrap(),
        None,
        task.request.clone(),
        "Historical task".into(),
    )?;
    host.store.start_workflow(task.id, request)?;
    host.dispatch(Request::Shutdown {})?;
    drop(host);

    let settings_path = root.path().join("settings.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&settings_path)?)?;
    // A nonexistent executable makes any accidental connection probe fail.
    saved["runtime"]["clients"] = json!([{
        "provider":"antigravity", "executable":root.path().join("removed-cli"),
        "account":model.account, "label":"Old account label",
        "model_catalog":{"source":"antigravity_models","observed":true,
            "missing_model_reason":"cli_version_and_account","excluded":[]}
    }]);
    saved["runtime"]["catalog"] = json!([capability]);
    fs::write(&settings_path, serde_json::to_vec(&saved)?)?;
    let old_settings = fs::read(&settings_path)?;
    let removal_path = root.path().join("account-removal.json");
    fs::write(
        &removal_path,
        serde_json::to_vec(&json!({"client":saved["runtime"]["clients"][0]}))?,
    )?;
    let db = rusqlite::Connection::open(root.path().join("tasks.sqlite"))?;
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, 3);
    let attempt = json!({
        "id":1,"task_id":task.id,"account_label":"Old account label",
        "assignment":{"model":model,"role":"lead","billing":"Subscription","writes_workspace":true},
        "started_ms":100,"ended_ms":200,"last_seq":1,"outcome":"Succeeded",
        "stop":{"provider_finished":true,"owned_processes_stopped":true,
            "external_writers_stopped":true,"detail":"Historical cleanup"},
        "reason":"Historical run"
    });
    let state = json!({"attempt_id":1,"session_id":"old-session","profile_id":1,
        "account":model.account,"turns_started":1,"protocol_failed":false,
        "turn_id":"turn-1","turn_status":"Completed","settled_turn":"turn-1"});
    db.execute(
        "INSERT INTO attempts(id,task_id,data) VALUES(1,?1,?2)",
        rusqlite::params![task.id, attempt.to_string()],
    )?;
    db.execute(
        "INSERT INTO provider_states(attempt_id,data) VALUES(1,?1)",
        [state.to_string()],
    )?;
    db.execute(
        "INSERT INTO events(task_id,attempt_id,at_ms,kind,data) VALUES(?1,1,100,'admitted',?2)",
        rusqlite::params![task.id, attempt.to_string()],
    )?;
    db.execute("INSERT INTO provider_snapshots(provider,account,data) VALUES('google:antigravity-cli',?1,?2)",
        rusqlite::params![model.account, json!({"observations":[],"display_windows":[]}).to_string()])?;
    let profile = root.path().join("tasks.sqlite.gemini/legacy-profile");
    fs::create_dir_all(&profile)?;
    fs::write(profile.join("session"), "keep until permanent deletion")?;

    let mut host = AppHost::open(root.path())?;
    assert_eq!(fs::read(&settings_path)?, old_settings);
    assert!(!removal_path.exists());
    assert!(host.settings.runtime.clients.is_empty());
    assert!(host.settings.runtime.catalog.is_empty());
    assert!(host.cli_checks.rows.is_empty());
    assert!(crate::host::cleanup_clients(root.path())?.is_empty());
    assert_eq!(host.store.role_revision(lead.reference)?, lead);
    assert_eq!(
        serde_json::to_value(
            host.store
                .crew_revision(host.store.task(task.id)?.crew.unwrap())?
        )?,
        json!(crew)
    );
    let home = host.home(None)?;
    assert_eq!(home["connections"].as_array().unwrap().len(), 2);
    assert!(home["usage"].as_array().unwrap().is_empty());
    let opened = host.open_task(task.id)?;
    assert!(!opened["control"]["running"].as_bool().unwrap());
    assert!(opened["thread"].is_object());
    let report = host.store.report(task.id)?;
    assert_eq!(report.attempts.len(), 1);
    assert_eq!(report.attempts[0].attempt.assignment.model, model);
    assert_eq!(
        report.attempts[0].attempt.account_label.as_deref(),
        Some("Old account label")
    );
    assert_eq!(report.attempts[0].submitted_turns, Some(1));
    assert_eq!(report.account_labels[0].label, "Old account label");
    let preserved: String = db.query_row(
        "SELECT data FROM provider_states WHERE attempt_id=1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(serde_json::from_str::<Value>(&preserved)?, state);
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        version
    );
    assert!(profile.join("session").exists());

    // Connecting a supported catalog must not silently replace the retired model.
    let mut client = Client::new(Provider::Codex, root.path().join("unused-codex"));
    client.account = Some("current".into());
    let mut current = capability;
    current.model = ModelId {
        provider: "openai".into(),
        account: "current".into(),
        product: "codex".into(),
        model: "gpt-6.1-sol".into(),
    };
    current.effort = EffortSupport::Levels(vec!["high".into()]);
    current.default_effort = Some("high".into());
    let catalog = [current];
    let choices = app_core::recommendations::calculate(&[client], &catalog);
    assert!(choices.for_role("Lead").is_some());
    host.store.fill_recommended_roles(&choices, &catalog)?;
    assert_eq!(host.store.role_revision(lead.reference)?, lead);
    assert_eq!(
        host.store
            .roles()?
            .into_iter()
            .find(|r| r.reference.id == lead.reference.id)
            .unwrap(),
        lead
    );
    host.save_settings(&host.settings)?;
    let current: Value = serde_json::from_slice(&fs::read(&settings_path)?)?;
    assert_eq!(current["runtime"]["clients"], json!([]));
    assert_eq!(current["runtime"]["catalog"], json!([]));
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

/// Split view: each pane's task keeps its own view, and closing one pane's
/// view leaves the other pane's session valid.
#[test]
fn split_views_keep_the_other_pane() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let roles = host.store.roles()?;
    let lead = roles
        .iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap()
        .reference;
    let mut others = Vec::new();
    for title in ["Second pane", "Third task"] {
        let task = host.store.create_git_task_with_roles(
            title,
            &p.workspace,
            "main",
            &[lead],
            Some(lead.id),
        )?;
        others.push(task.id);
    }
    let (a, b, c) = (p.task.id, others[0], others[1]);
    let session = |view: &Value| view["control"]["session"].as_str().unwrap().to_owned();
    let poll = |host: &mut AppHost, task_id: i64, session: &str| {
        host.dispatch(Request::Poll {
            task_id,
            session: session.to_owned(),
            since_revision: None,
            report_revision: None,
        })
    };
    let a_session = session(&host.dispatch(Request::OpenTask { task_id: a })?);
    let b_session = session(&host.dispatch(Request::PrepareTask { task_id: b })?);
    poll(&mut host, a, &a_session)?;
    poll(&mut host, b, &b_session)?;

    // The left pane shows c instead of a.
    host.dispatch(Request::CloseView { task_id: a })?;
    let c_session = session(&host.dispatch(Request::PrepareTask { task_id: c })?);
    assert!(poll(&mut host, a, &a_session).is_err());
    poll(&mut host, b, &b_session)?;
    poll(&mut host, c, &c_session)?;
    assert_eq!(host.views.len(), 2);

    host.dispatch(Request::CloseView { task_id: b })?;
    assert!(poll(&mut host, b, &b_session).is_err());
    poll(&mut host, c, &c_session)?;
    Ok(())
}

#[test]
fn clean_up_removes_clean_copies_of_tasks_idle_for_a_week_and_keeps_the_branch() -> Result<()> {
    let (p, mut host) = fixture()?;
    fs::write(p.workspace.join("tracked.txt"), "initial\n")?;
    let git = |dir: &Path, args: &[&str]| -> Result<String> {
        let output = std::process::Command::new("/usr/bin/git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    };
    git(&p.workspace, &["init", "--quiet"])?;
    fs::write(p.workspace.join(".gitignore"), ".env.local\n")?;
    git(&p.workspace, &["add", "tracked.txt", ".gitignore"])?;
    git(&p.workspace, &["commit", "--quiet", "-m", "initial"])?;
    // A limit stops each task before any call, so nothing runs.
    p.mode(FixtureProvider::Codex, "quota-high")?;
    let crew = host.store.default_crew()?.reference;
    let task = |host: &mut AppHost, request: &str| -> Result<i64> {
        let id = create_selected_task(
            host,
            Some(p.workspace.clone()),
            "HEAD".into(),
            CrewSelection::Saved { crew },
            request.into(),
        )?["task_id"]
            .as_i64()
            .unwrap();
        wait(host, |s| s.waiting_until.is_some())?;
        host.runtime.close_task(id)?;
        Ok(id)
    };
    let done = task(&mut host, "Finished a while ago")?;
    let recent = task(&mut host, "Finished today")?;
    let waiting = task(&mut host, "Still waits on its limit")?;
    let db = rusqlite::Connection::open(&p.db)?;
    for id in [done, recent] {
        db.execute("DELETE FROM task_limits WHERE task_id=?1", [id])?;
        db.execute("UPDATE tasks SET state='\"Completed\"' WHERE id=?1", [id])?;
    }
    for id in [done, waiting] {
        db.execute("UPDATE events SET at_ms=1 WHERE task_id=?1", [id])?;
        db.execute("UPDATE timeline_entries SET at_ms=1 WHERE task_id=?1", [id])?;
    }
    let copy = host.store.task_checkout(done)?.unwrap().directory;
    let measured = |host: &mut AppHost| -> Result<Value> {
        host.dispatch(Request::MeasureTaskCopies {})?;
        let home = until(host, |_, home| {
            home["storage"]["task_copies"]["measuring"] == false
        })?;
        Ok(home["storage"]["task_copies"].clone())
    };
    // Neither hidden untracked files nor a missing pointer may look clean.
    git(&p.workspace, &["config", "status.showUntrackedFiles", "no"])?;
    fs::rename(copy.join(".git"), copy.join("saved-pointer"))?;
    assert_eq!(measured(&mut host)?["idle"], json!([]));
    fs::rename(copy.join("saved-pointer"), copy.join(".git"))?;
    fs::write(copy.join("draft.txt"), "unsaved\n")?;
    let copies = measured(&mut host)?;
    assert_eq!(copies["idle"], json!([]));
    assert!(copies["total_bytes"].as_u64().unwrap() > 0);
    fs::remove_file(copy.join("draft.txt"))?;
    fs::write(copy.join(".env.local"), "only in this worktree")?;
    let protected = measured(&mut host)?;
    assert_eq!(protected["idle"], json!([]));
    assert_eq!(protected["idle_bytes"], 0);
    fs::remove_file(copy.join(".env.local"))?;
    let copies = measured(&mut host)?;
    assert_eq!(copies["idle"], json!([done]));
    assert!(copies["idle_bytes"].as_u64().unwrap() > 0);

    let branch = host
        .store
        .git_workspace(done)?
        .unwrap()
        .worktree
        .unwrap()
        .branch;
    let reply = host.dispatch(Request::CleanUpTaskCopies {
        tasks: vec![done, recent, waiting],
    })?;
    assert_eq!(reply["removed"], 1);
    assert!(!copy.exists());
    assert!(host.store.task_checkout(recent)?.is_some());
    assert!(host.store.task_checkout(waiting)?.is_some());
    assert!(git(&p.workspace, &["branch", "--list", &branch])?.contains(&branch));
    Ok(())
}

#[test]
fn copy_diagnostics_names_versions_without_the_account() -> Result<()> {
    let (_p, mut host) = fixture()?;
    let text = host.dispatch(Request::Diagnostics {})?["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(text.starts_with("Bremen "), "{text}");
    assert!(
        text.contains("Codex ") && text.contains("1 account(s) connected"),
        "{text}"
    );
    let account = host.settings.runtime.clients[0].account.clone().unwrap();
    assert!(!text.contains(&account), "{text}");
    Ok(())
}

use anyhow::{Context, Result};
use sitta_runtime::{
    runtime::{Request, Runtime, Scenario},
    store::Task,
};
use std::{path::PathBuf, time::Duration};

fn open(root: &std::path::Path) -> Result<Runtime> {
    Runtime::open(
        root.to_path_buf(),
        PathBuf::from(env!("CARGO_BIN_EXE_sitta")),
        || {},
    )
}
fn request(workspace: &str, scenario: Scenario, fallback: bool) -> Request {
    Request {
        prompt: "fixture".into(),
        workspace: workspace.into(),
        scenario,
        fallback,
    }
}
async fn terminal(runtime: &Runtime, id: i64) -> Result<Task> {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let task = runtime
                .tasks()
                .await?
                .into_iter()
                .find(|t| t.id == id)
                .context("task missing")?;
            if !["queued", "running", "stopping"].contains(&task.status.as_str()) {
                return Ok(task);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?
}
async fn started(runtime: &Runtime, id: i64) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !runtime
            .events(id)
            .await?
            .iter()
            .any(|e| e.kind == "progress")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    })
    .await?
}
#[tokio::test]
async fn quota_stops_stubborn_parent_and_child_before_fallback() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let runtime = open(tmp.path())?;
    let id = runtime
        .submit(request("project", Scenario::Quota, true))
        .await?;
    let task = terminal(&runtime, id).await?;
    assert_eq!(task.status, "completed");
    assert_eq!(task.provider, "모의 폴백");
    assert!(!task.unsafe_owner);
    let report = runtime.report(id).await?;
    assert_eq!(report.len(), 2);
    assert_eq!(report[0].provider, "모의 기본");
    assert_eq!(report[1].provider, "모의 폴백");
    assert_eq!(report[1].previous_run, report[0].id);
    assert_eq!(report[1].previous_seq, 3);
    assert!(report[1].switch_reason.contains("weekly:"));
    assert!(report[1].started_ms >= report[0].started_ms);
    assert!(report.iter().all(|r| r.source == "fixture"
        && r.input_tokens == Some(0)
        && r.cost_usd_micros == Some(0)));
    let events = runtime.events(id).await?;
    let fallback = events
        .iter()
        .position(|e| e.kind == "fallback")
        .context("fallback missing")?;
    assert!(events[..fallback].iter().any(|e| e.kind == "stopping"));
    let heartbeat = tmp
        .path()
        .join("workspaces/project/run-1/child-heartbeat.txt");
    let before = std::fs::read(&heartbeat)?;
    assert!(!before.is_empty());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(before, std::fs::read(&heartbeat)?);
    runtime.shutdown().await?;
    Ok(())
}
#[tokio::test]
async fn no_fallback_and_uncertain_stop_do_not_start_a_second_writer() -> Result<()> {
    for (scenario, uncertain) in [(Scenario::Quota, false), (Scenario::UnknownStop, true)] {
        let tmp = tempfile::tempdir()?;
        let runtime = open(tmp.path())?;
        let id = runtime
            .submit(request("project", scenario, uncertain))
            .await?;
        let task = terminal(&runtime, id).await?;
        assert_eq!(task.status, "paused");
        assert_eq!(task.run_id, 1);
        assert_eq!(task.unsafe_owner, uncertain);
        let report = runtime.report(id).await?;
        assert_eq!(report.len(), 1);
        assert!(report[0].switch_from.is_empty());
        assert!(!runtime
            .events(id)
            .await?
            .iter()
            .any(|e| e.kind == "fallback"));
        if uncertain {
            assert!(runtime
                .submit(request("project", Scenario::Complete, true))
                .await
                .is_err());
        }
        runtime.shutdown().await?;
    }
    Ok(())
}
#[tokio::test]
async fn stale_usage_and_paid_api_do_not_spawn() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let runtime = open(tmp.path())?;
    for scenario in [Scenario::Stale, Scenario::Api] {
        let id = runtime.submit(request("project", scenario, false)).await?;
        let task = terminal(&runtime, id).await?;
        assert_eq!(task.status, "paused");
        assert_eq!(task.run_id, 0);
        assert!(runtime.report(id).await?.is_empty());
        assert!(!task.unsafe_owner);
        assert!(!tmp.path().join("workspaces").exists());
    }
    runtime.shutdown().await?;
    Ok(())
}
#[tokio::test]
async fn cancellation_has_no_fallback_and_no_surviving_writes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let runtime = open(tmp.path())?;
    let id = runtime
        .submit(request("project", Scenario::UnknownStop, true))
        .await?;
    started(&runtime, id).await?;
    runtime.cancel(id).await?;
    let task = terminal(&runtime, id).await?;
    // UnknownStop deliberately withholds stop evidence even after physical cleanup.
    assert_eq!(task.status, "paused");
    assert!(!runtime
        .events(id)
        .await?
        .iter()
        .any(|e| e.kind == "fallback"));
    let path = tmp.path().join("workspaces/project/run-1/heartbeat.txt");
    let bytes = std::fs::read(&path)?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(bytes, std::fs::read(path)?);
    runtime.shutdown().await?;
    Ok(())
}
#[tokio::test]
async fn workspace_claim_and_concurrency_cap_are_atomic() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let runtime = open(tmp.path())?;
    let (a, b) = tokio::join!(
        runtime.submit(request("same", Scenario::Complete, false)),
        runtime.submit(request("same", Scenario::Complete, false))
    );
    assert_ne!(a.is_ok(), b.is_ok());
    runtime
        .submit(request("other", Scenario::Complete, false))
        .await?;
    assert!(runtime
        .submit(request("third", Scenario::Complete, false))
        .await
        .is_err());
    runtime.shutdown().await?;
    assert!(runtime
        .tasks()
        .await?
        .iter()
        .all(|t| t.status == "interrupted" && !t.unsafe_owner));
    assert!(runtime
        .submit(request("after_exit", Scenario::Complete, false))
        .await
        .is_err());
    Ok(())
}
#[tokio::test]
async fn persistence_and_single_runtime_lock() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let runtime = open(tmp.path())?;
    assert!(open(tmp.path()).is_err());
    let id = runtime
        .submit(request("project", Scenario::Complete, false))
        .await?;
    assert_eq!(terminal(&runtime, id).await?.status, "completed");
    runtime.shutdown().await?;
    let count = runtime.events(id).await?.len();
    drop(runtime);
    let reopened = open(tmp.path())?;
    assert_eq!(reopened.tasks().await?[0].status, "completed");
    assert_eq!(reopened.events(id).await?.len(), count);
    reopened.shutdown().await?;
    Ok(())
}
#[tokio::test]
async fn invalid_workspace_cannot_escape_fixture_root() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let runtime = open(tmp.path())?;
    for workspace in ["../escape", "/tmp/escape", "", "a/b"] {
        assert!(runtime
            .submit(request(workspace, Scenario::Complete, false))
            .await
            .is_err());
    }
    assert!(runtime.tasks().await?.is_empty());
    runtime.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn quota_observation_is_shared_across_tasks_and_new_assignments() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let runtime = open(tmp.path())?;
    let a = runtime
        .submit(request("one", Scenario::Quota, true))
        .await?;
    let b = runtime
        .submit(request("two", Scenario::Complete, true))
        .await?;
    assert_eq!(terminal(&runtime, a).await?.provider, "모의 폴백");
    assert_eq!(terminal(&runtime, b).await?.provider, "모의 폴백");
    let c = runtime
        .submit(request("three", Scenario::Complete, false))
        .await?;
    let task = terminal(&runtime, c).await?;
    assert_eq!(task.status, "paused");
    assert_eq!(task.run_id, 0);
    runtime.reset_fixture_usage().await?;
    let d = runtime
        .submit(request("three", Scenario::Complete, false))
        .await?;
    assert_eq!(terminal(&runtime, d).await?.status, "completed");
    runtime.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn quit_stops_writers_that_are_already_running() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let runtime = open(tmp.path())?;
    let a = runtime
        .submit(request("one", Scenario::Complete, true))
        .await?;
    let b = runtime
        .submit(request("two", Scenario::Complete, true))
        .await?;
    started(&runtime, a).await?;
    started(&runtime, b).await?;
    runtime.shutdown().await?;
    let tasks = runtime.tasks().await?;
    assert!(tasks
        .iter()
        .all(|t| t.status == "interrupted" && !t.unsafe_owner));
    for task in tasks {
        let path = tmp
            .path()
            .join("workspaces")
            .join(task.workspace)
            .join(format!("run-{}", task.run_id))
            .join("heartbeat.txt");
        let before = std::fs::read(&path)?;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(before, std::fs::read(path)?);
    }
    Ok(())
}

#[tokio::test]
async fn five_hour_limit_blocks_even_with_weekly_capacity_and_is_visible() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let runtime = open(tmp.path())?;
    let before = runtime.usage().await;
    assert_eq!(before.len(), 4);
    assert!(before
        .iter()
        .all(|u| u.used_percent == 10.0 && u.observed_ms > 0));
    let id = runtime
        .submit(request("short_window", Scenario::QuotaFiveHour, true))
        .await?;
    assert_eq!(terminal(&runtime, id).await?.provider, "모의 폴백");
    let usage = runtime.usage().await;
    let short = usage
        .iter()
        .find(|u| u.provider == "모의 기본" && u.window == "5h")
        .context("5h missing")?;
    let weekly = usage
        .iter()
        .find(|u| u.provider == "모의 기본" && u.window == "weekly")
        .context("weekly missing")?;
    assert_eq!((short.used_percent, short.max_percent), (90.0, 90.0));
    assert_eq!((weekly.used_percent, weekly.max_percent), (10.0, 80.0));
    assert!(short.resets_ms < weekly.resets_ms);
    assert!(runtime
        .events(id)
        .await?
        .iter()
        .any(|e| e.kind == "fallback" && e.message.contains("5h:")));
    let blocked = runtime
        .submit(request("next", Scenario::Complete, false))
        .await?;
    let task = terminal(&runtime, blocked).await?;
    assert_eq!(task.run_id, 0);
    assert_eq!(task.status, "paused");
    runtime.reset_fixture_usage().await?;
    assert!(runtime.usage().await.iter().all(|u| u.used_percent == 10.0));
    runtime.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn preflight_fallback_reports_no_primary_call() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let runtime = open(tmp.path())?;
    let id = runtime
        .submit(request("project", Scenario::Stale, true))
        .await?;
    assert_eq!(terminal(&runtime, id).await?.status, "completed");
    let report = runtime.report(id).await?;
    assert_eq!(report.len(), 1);
    assert_eq!(report[0].provider, "모의 폴백");
    assert_eq!((report[0].previous_run, report[0].previous_seq), (0, 0));
    assert_eq!(report[0].switch_from, "모의 기본");
    assert!(!report[0].switch_reason.is_empty());
    runtime.shutdown().await?;
    Ok(())
}

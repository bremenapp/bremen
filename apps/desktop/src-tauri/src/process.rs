use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::os::unix::process::CommandExt;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
};

#[derive(Debug, Serialize, Deserialize)]
pub struct WorkerEvent {
    pub seq: u32,
    pub five_hour_percent: f64,
    pub weekly_percent: f64,
    pub complete: bool,
}

pub struct OwnedProcess {
    child: Child,
    output: BufReader<tokio::process::ChildStdout>,
    pgid: i32,
    armed: bool,
}
impl OwnedProcess {
    pub fn spawn(executable: &Path, cwd: &Path, mode: &str) -> Result<Self> {
        let mut cmd = Command::new(executable);
        cmd.args(["--fixture-worker", mode])
            .current_dir(cwd)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        // The fixture and its child share an owned process group. This is not a sandbox.
        cmd.as_std_mut().process_group(0);
        let mut child = cmd.spawn().context("모의 실행기를 시작하지 못했습니다.")?;
        let pgid = child.id().context("실행기 식별자가 없습니다.")? as i32;
        let output = BufReader::new(child.stdout.take().context("실행기 출력이 없습니다.")?);
        Ok(Self {
            child,
            output,
            pgid,
            armed: true,
        })
    }
    pub async fn next(&mut self) -> Result<Option<WorkerEvent>> {
        let mut bytes = Vec::new();
        // An unfinished frame is discarded only when the caller stops this run.
        // Cap reads for protocol failures as well as normal fixture frames.
        loop {
            let buf = self.output.fill_buf().await?;
            if buf.is_empty() {
                if bytes.is_empty() {
                    return Ok(None);
                }
                bail!("모의 실행기의 출력이 중간에 종료됐습니다.");
            }
            let take = buf
                .iter()
                .position(|b| *b == b'\n')
                .map_or(buf.len(), |n| n + 1);
            if bytes.len() + take > 1024 {
                bail!("실행기 이벤트 크기 제한을 초과했습니다.");
            }
            bytes.extend_from_slice(&buf[..take]);
            self.output.consume(take);
            if bytes.last() == Some(&b'\n') {
                return Ok(Some(serde_json::from_slice(&bytes)?));
            }
        }
    }
    pub async fn stop(&mut self) -> Result<bool> {
        self.signal(libc::SIGTERM)?;
        let _ = tokio::time::timeout(Duration::from_millis(400), self.child.wait()).await;
        if self.exists() {
            self.signal(libc::SIGKILL)?;
        }
        tokio::time::timeout(Duration::from_secs(3), self.child.wait()).await??;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while self.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let gone = !self.exists();
        if gone {
            self.armed = false;
        }
        Ok(gone)
    }
    fn exists(&self) -> bool {
        // EPERM also means that something still exists; fail closed.
        unsafe {
            libc::kill(-self.pgid, 0) == 0
                || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
        }
    }
    fn signal(&self, signal: i32) -> Result<()> {
        if unsafe { libc::kill(-self.pgid, signal) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error.into());
            }
        }
        Ok(())
    }
}
impl Drop for OwnedProcess {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.signal(libc::SIGKILL);
        }
    }
}

/// Local fixture only: no model, auth, network, shell, or user command execution.
pub fn fixture_worker(mode: &str) -> Result<()> {
    use std::io::Write;
    if mode == "child" {
        unsafe {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
        }
        for _ in 0..80 {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("child-heartbeat.txt")?;
            writeln!(f, "tick")?;
            std::thread::sleep(Duration::from_millis(100));
        }
        return Ok(());
    }
    let mut child = if matches!(mode, "quota" | "quota_five_hour" | "unknown_stop") {
        unsafe {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
        }
        Some(
            std::process::Command::new(std::env::current_exe()?)
                .args(["--fixture-worker", "child"])
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        )
    } else {
        None
    };
    for seq in 1..=20 {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("heartbeat.txt")?;
        writeln!(f, "{seq}")?;
        let complete = seq == 20 && mode == "complete";
        if complete {
            std::fs::write("result.txt", "fixture-complete\n")?;
        }
        let event = WorkerEvent {
            seq,
            five_hour_percent: if seq >= 3 && mode == "quota_five_hour" {
                90.0
            } else {
                10.0
            },
            weekly_percent: if seq >= 3 && matches!(mode, "quota" | "unknown_stop") {
                80.0
            } else {
                10.0
            },
            complete,
        };
        println!("{}", serde_json::to_string(&event)?);
        std::io::stdout().flush()?;
        std::thread::sleep(Duration::from_millis(100));
    }
    if let Some(child) = child.as_mut() {
        let _ = child.wait();
    }
    Ok(())
}
